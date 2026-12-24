//! The sorts of Cheby's types in the prover's logic (§13.14.5, D-2352).
//!
//! - Every integer type is an SMT `Int`: at the first level a mathematical
//!   integer, and at the strict level one whose operations must stay in the
//!   type's range (D-2347).
//! - `Bool` is SMT's `Bool`, `String` SMT's `String`, `Float` and `F32` the
//!   IEEE sorts of their widths, a `List` a sequence of its elements, and a
//!   `Bytes` the sequence of its bytes (D-2936).
//! - A type with constructors and a tuple are datatypes, one for each
//!   instance with its type arguments in place, declared together where
//!   they refer to each other. One that holds a list of itself and has no
//!   other end gets an extra constructor there ([`ground`], D-3030).
//! - `Map`, `Set`, function types, `dyn` types, external types and the type
//!   parameters of the function being proved are sorts the prover knows
//!   nothing of. Their values are equal only when the solver can show it.
//!   What a `Map` and a `Set` hold is said by unknown functions of the value
//!   (`encode/models.rs`).

use std::fmt::Write as _;

use cheby_iface::{CtorFields, DefId, ItemSig, ParamIdx, Ty, TyKind, TypeDefKind, builtin};
use rustc_hash::FxHashMap;

use super::program::Program;
use super::smt::sym;

mod ground;

/// A construct the encoding does not handle: a value of it is unknown, and
/// an obligation that needs it is not proved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unsupported(pub(crate) String);

/// The most types whose values one query names. A type that grows as it unfolds
/// would need more than any number, and is refused by its name (D-3094).
const MAX_INSTANCES: usize = 256;

/// What a sort is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SortKind {
    /// An integer type: `Int`'s range depends on the target, so it has no
    /// bounds here; a sized type has its own.
    Int {
        bounds: Option<(i128, i128)>,
        width: u32,
        signed: bool,
    },
    Bool,
    Str,
    /// `Float` (`double`) or `F32`.
    Float {
        double: bool,
    },
    /// A `List` of the type, or a `Bytes`, a sequence of `U8`.
    Seq(Ty),
    /// A datatype: a type with constructors, or a tuple.
    Adt(Vec<CtorSort>),
    /// A sort the prover knows nothing of.
    Opaque,
}

/// A constructor of a datatype.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CtorSort {
    /// The Cheby constructor; `None` for a tuple's.
    pub(crate) def: Option<DefId>,
    pub(crate) smt: String,
    pub(crate) fields: Vec<FieldSort>,
    /// Whether the fields have names, as in `Point { x: Int, y: Int }`.
    pub(crate) named: bool,
}

/// How a counterexample writes a value of a constructor (D-2547).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CtorView {
    /// The constructor's name, empty for a tuple.
    pub(crate) name: String,
    pub(crate) fields: Vec<String>,
    pub(crate) named: bool,
}

impl CtorView {
    /// The constructor applied to the literals `values`.
    #[must_use]
    pub(crate) fn write(&self, values: &[String]) -> String {
        if self.name.is_empty() {
            return format!("({})", values.join(", "));
        }
        if values.is_empty() {
            return self.name.clone();
        }
        if self.named {
            let fields: Vec<String> = self
                .fields
                .iter()
                .zip(values)
                .map(|(name, value)| format!("{name}: {value}"))
                .collect();
            return format!("{} {{ {} }}", self.name, fields.join(", "));
        }
        format!("{}({})", self.name, values.join(", "))
    }
}

/// A field of a constructor, with the instance's type arguments in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FieldSort {
    pub(crate) selector: String,
    pub(crate) ty: Ty,
    pub(crate) name: String,
}

#[derive(Clone, Debug)]
struct SortInfo {
    smt: String,
    kind: SortKind,
    /// The datatypes its declaration names, by index.
    deps: Vec<usize>,
    datatype: bool,
    /// The constructor that only the solver has, if it needs one (D-3030).
    extra: Option<String>,
}

/// The sorts of one query.
pub(crate) struct Sorts<'p> {
    program: &'p Program<'p>,
    by_ty: FxHashMap<Ty, usize>,
    infos: Vec<SortInfo>,
    /// The names of the type parameters of the function being proved.
    params: FxHashMap<ParamIdx, String>,
}

impl std::fmt::Debug for Sorts<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sorts")
            .field("sorts", &self.infos.len())
            .finish_non_exhaustive()
    }
}

impl<'p> Sorts<'p> {
    pub(crate) fn new(program: &'p Program<'p>) -> Self {
        Self {
            program,
            by_ty: FxHashMap::default(),
            infos: Vec::new(),
            params: FxHashMap::default(),
        }
    }

    /// Names the type parameter `param` of the function being proved.
    pub(crate) fn name_param(&mut self, param: ParamIdx, name: &str) {
        self.params.insert(param, name.to_owned());
    }

    /// The sort of `ty`, declared on first use.
    ///
    /// # Errors
    ///
    /// A type that grows as it unfolds, and one more than a query may have.
    pub(crate) fn sort(&mut self, ty: Ty) -> Result<String, Unsupported> {
        self.known(ty).and_then(|i| {
            self.infos
                .get(i)
                .map(|info| info.smt.clone())
                .ok_or_else(|| Unsupported("a sort out of range".to_owned()))
        })
    }

    /// What the sort of `ty` is, declared on first use.
    ///
    /// # Errors
    ///
    /// As [`Self::sort`].
    pub(crate) fn kind(&mut self, ty: Ty) -> Result<SortKind, Unsupported> {
        self.known(ty).and_then(|i| {
            self.infos
                .get(i)
                .map(|info| info.kind.clone())
                .ok_or_else(|| Unsupported("a sort out of range".to_owned()))
        })
    }

    /// The place of `ty`'s sort, declared with all that it names.
    fn known(&mut self, ty: Ty) -> Result<usize, Unsupported> {
        let before = self.infos.len();
        let at = self.index(ty);
        if at.is_err() {
            // What was declared on the way names a type that has no sort.
            self.infos.truncate(before);
            self.by_ty.retain(|_, at| *at < before);
        } else if self.infos.len() != before {
            self.ground();
        }
        at
    }

    #[expect(clippy::too_many_lines, reason = "one arm per kind of type")]
    fn index(&mut self, ty: Ty) -> Result<usize, Unsupported> {
        if let Some(&i) = self.by_ty.get(&ty) {
            return Ok(i);
        }
        if self.infos.len() >= MAX_INSTANCES {
            return Err(Unsupported(format!(
                "the values here are of more than {MAX_INSTANCES} types, and `{}` is one more",
                self.display(ty)
            )));
        }
        let program = self.program;
        let int = |width: u32, signed: bool| {
            let bounds = match (width, signed) {
                (_, true) => {
                    let half = 1_i128
                        .checked_shl(width.saturating_sub(1))
                        .unwrap_or(i128::MAX);
                    (half.saturating_neg(), half.saturating_sub(1))
                }
                (_, false) => (
                    0,
                    1_i128
                        .checked_shl(width)
                        .unwrap_or(i128::MAX)
                        .saturating_sub(1),
                ),
            };
            SortKind::Int {
                bounds: Some(bounds),
                width,
                signed,
            }
        };
        let (smt, kind) = match program.kind(ty) {
            TyKind::Named { def, args } => {
                let def = *def;
                if def == builtin::INT {
                    (
                        "Int".to_owned(),
                        SortKind::Int {
                            bounds: None,
                            width: 64,
                            signed: true,
                        },
                    )
                } else if def == builtin::I8 {
                    ("Int".to_owned(), int(8, true))
                } else if def == builtin::I16 {
                    ("Int".to_owned(), int(16, true))
                } else if def == builtin::I32 {
                    ("Int".to_owned(), int(32, true))
                } else if def == builtin::I64 {
                    ("Int".to_owned(), int(64, true))
                } else if def == builtin::U8 {
                    ("Int".to_owned(), int(8, false))
                } else if def == builtin::U16 {
                    ("Int".to_owned(), int(16, false))
                } else if def == builtin::U32 {
                    ("Int".to_owned(), int(32, false))
                } else if def == builtin::U64 {
                    ("Int".to_owned(), int(64, false))
                } else if def == builtin::BOOL {
                    ("Bool".to_owned(), SortKind::Bool)
                } else if def == builtin::STRING {
                    ("String".to_owned(), SortKind::Str)
                } else if def == builtin::FLOAT {
                    (
                        "(_ FloatingPoint 11 53)".to_owned(),
                        SortKind::Float { double: true },
                    )
                } else if def == builtin::F32 {
                    (
                        "(_ FloatingPoint 8 24)".to_owned(),
                        SortKind::Float { double: false },
                    )
                } else if def == builtin::LIST || def == builtin::BYTES {
                    let elem = if def == builtin::BYTES {
                        program.types().named(builtin::U8, [])
                    } else {
                        args.first().copied().unwrap_or(Ty::ERROR)
                    };
                    let inner = self.index(elem)?;
                    let inner_smt = self
                        .infos
                        .get(inner)
                        .map_or_else(String::new, |i| i.smt.clone());
                    let at =
                        self.push(ty, format!("(Seq {inner_smt})"), SortKind::Seq(elem), false);
                    if let Some(info) = self.infos.get_mut(at) {
                        info.deps.push(inner);
                    }
                    return Ok(at);
                } else if program.grows(def) {
                    return Err(Unsupported(format!(
                        "`{}` holds itself with larger type arguments, so its values are of \
                         types without end",
                        program.short_name(def)
                    )));
                } else if program.ctors(def).is_empty() {
                    (sym(&self.display(ty)), SortKind::Opaque)
                } else {
                    return self.adt(ty, def, args);
                }
            }
            TyKind::Tuple(elems) => return self.tuple(ty, elems),
            TyKind::Param(_)
            | TyKind::Fn { .. }
            | TyKind::Dyn { .. }
            | TyKind::Never
            | TyKind::Error => (sym(&self.display(ty)), SortKind::Opaque),
        };
        Ok(self.push(ty, smt, kind, false))
    }

    fn push(&mut self, ty: Ty, smt: String, kind: SortKind, datatype: bool) -> usize {
        let at = self.infos.len();
        self.infos.push(SortInfo {
            smt,
            kind,
            deps: Vec::new(),
            datatype,
            extra: None,
        });
        self.by_ty.insert(ty, at);
        at
    }

    /// The datatype of the instance `ty` of the type `def` with `args`.
    fn adt(&mut self, ty: Ty, def: DefId, args: &[Ty]) -> Result<usize, Unsupported> {
        let name = self.display(ty);
        let at = self.push(ty, sym(&name), SortKind::Opaque, true);
        let mut ctors = Vec::new();
        let mut deps = Vec::new();
        for ctor in self.program.ctors(def) {
            let ctor_name = format!("{name}.{}", self.program.short_name(ctor));
            let (tys, field_names, named): (Vec<Ty>, Vec<String>, bool) =
                match self.program.item(ctor).map(|item| &item.sig) {
                    Some(ItemSig::Ctor(sig)) => match &sig.fields {
                        CtorFields::Unit => (Vec::new(), Vec::new(), false),
                        CtorFields::Positional(tys) => (
                            tys.to_vec(),
                            (0..tys.len()).map(|i| i.to_string()).collect(),
                            false,
                        ),
                        CtorFields::Named(fields) => (
                            fields.iter().map(|&(_, t)| t).collect(),
                            fields
                                .iter()
                                .map(|&(n, _)| self.program.text(n).to_owned())
                                .collect(),
                            true,
                        ),
                    },
                    _ => (Vec::new(), Vec::new(), false),
                };
            let mut fields = Vec::new();
            for (field_ty, field_name) in tys.into_iter().zip(field_names) {
                let field_ty = subst(self.program, field_ty, args);
                let dep = self.index(field_ty)?;
                deps.push(dep);
                fields.push(FieldSort {
                    selector: sym(&format!("{ctor_name}.{field_name}")),
                    ty: field_ty,
                    name: field_name,
                });
            }
            ctors.push(CtorSort {
                def: Some(ctor),
                smt: sym(&ctor_name),
                fields,
                named,
            });
        }
        if let Some(info) = self.infos.get_mut(at) {
            info.kind = SortKind::Adt(ctors);
            info.deps = deps;
        }
        Ok(at)
    }

    /// The datatype of the tuple `ty`.
    fn tuple(&mut self, ty: Ty, elems: &[Ty]) -> Result<usize, Unsupported> {
        let name = self.display(ty);
        let at = self.push(ty, sym(&name), SortKind::Opaque, true);
        let mut fields = Vec::new();
        let mut deps = Vec::new();
        for (i, &elem) in elems.iter().enumerate() {
            deps.push(self.index(elem)?);
            fields.push(FieldSort {
                selector: sym(&format!("{name}.{i}")),
                ty: elem,
                name: i.to_string(),
            });
        }
        if let Some(info) = self.infos.get_mut(at) {
            info.kind = SortKind::Adt(vec![CtorSort {
                def: None,
                smt: sym(&format!("{name}.tuple")),
                fields,
                named: false,
            }]);
            info.deps = deps;
        }
        Ok(at)
    }

    /// The declarations of every sort used so far: the unknown sorts, then
    /// the datatypes, each group of datatypes that refer to each other in
    /// one `declare-datatypes`, after the groups it refers to.
    #[must_use]
    pub(crate) fn declarations(&self) -> String {
        let mut out = String::new();
        for info in &self.infos {
            if info.kind == SortKind::Opaque && !info.datatype {
                let _ = writeln!(out, "(declare-sort {} 0)", info.smt);
            }
        }
        for group in self.groups() {
            let heads: Vec<String> = group
                .iter()
                .filter_map(|&i| self.infos.get(i))
                .map(|info| format!("({} 0)", info.smt))
                .collect();
            let bodies: Vec<String> = group
                .iter()
                .filter_map(|&i| self.infos.get(i))
                .map(|info| {
                    let SortKind::Adt(ctors) = &info.kind else {
                        return "()".to_owned();
                    };
                    let mut ctors: Vec<String> = ctors
                        .iter()
                        .map(|ctor| {
                            let mut text = format!("({}", ctor.smt);
                            for field in &ctor.fields {
                                let field_sort = self
                                    .by_ty
                                    .get(&field.ty)
                                    .and_then(|&i| self.infos.get(i))
                                    .map_or("Int", |i| i.smt.as_str());
                                let _ = write!(text, " ({} {field_sort})", field.selector);
                            }
                            text.push(')');
                            text
                        })
                        .collect();
                    ctors.extend(info.extra.iter().map(|extra| format!("({extra})")));
                    format!("({})", ctors.join(" "))
                })
                .collect();
            let _ = writeln!(
                out,
                "(declare-datatypes ({}) ({}))",
                heads.join(" "),
                bodies.join(" ")
            );
        }
        out
    }

    /// The datatypes in groups that refer to each other, each group after
    /// the ones it refers to.
    fn groups(&self) -> Vec<Vec<usize>> {
        self.components()
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .filter(|&i| self.infos.get(i).is_some_and(|info| info.datatype))
                    .collect::<Vec<_>>()
            })
            .filter(|group| !group.is_empty())
            .collect()
    }

    /// The sorts in groups that refer to each other, each group after the ones
    /// it refers to (Tarjan's strongly connected components, whose order is
    /// already the one declarations need).
    fn components(&self) -> Vec<Vec<usize>> {
        struct Walk<'s> {
            infos: &'s [SortInfo],
            index: Vec<Option<usize>>,
            low: Vec<usize>,
            on_stack: Vec<bool>,
            stack: Vec<usize>,
            next: usize,
            out: Vec<Vec<usize>>,
        }
        impl Walk<'_> {
            fn visit(&mut self, v: usize) {
                if let Some(slot) = self.index.get_mut(v) {
                    *slot = Some(self.next);
                }
                if let Some(slot) = self.low.get_mut(v) {
                    *slot = self.next;
                }
                self.next = self.next.saturating_add(1);
                self.stack.push(v);
                if let Some(slot) = self.on_stack.get_mut(v) {
                    *slot = true;
                }
                let deps = self.infos.get(v).map_or_else(Vec::new, |i| i.deps.clone());
                for w in deps {
                    match self.index.get(w).copied().flatten() {
                        None => {
                            self.visit(w);
                            let low_w = self.low.get(w).copied().unwrap_or(usize::MAX);
                            if let Some(low_v) = self.low.get_mut(v) {
                                *low_v = (*low_v).min(low_w);
                            }
                        }
                        Some(index_w) => {
                            if self.on_stack.get(w).copied().unwrap_or(false)
                                && let Some(low_v) = self.low.get_mut(v)
                            {
                                *low_v = (*low_v).min(index_w);
                            }
                        }
                    }
                }
                if self.low.get(v) == self.index.get(v).copied().flatten().as_ref() {
                    let mut group = Vec::new();
                    while let Some(w) = self.stack.pop() {
                        if let Some(slot) = self.on_stack.get_mut(w) {
                            *slot = false;
                        }
                        group.push(w);
                        if w == v {
                            break;
                        }
                    }
                    group.reverse();
                    self.out.push(group);
                }
            }
        }
        let n = self.infos.len();
        let mut walk = Walk {
            infos: &self.infos,
            index: vec![None; n],
            low: vec![0; n],
            on_stack: vec![false; n],
            stack: Vec::new(),
            next: 0,
            out: Vec::new(),
        };
        for v in 0..n {
            if walk.index.get(v).copied().flatten().is_none() {
                walk.visit(v);
            }
        }
        walk.out
    }

    /// The constructor of `ty`'s datatype that is the Cheby constructor
    /// `ctor`.
    ///
    /// # Errors
    ///
    /// As [`Self::sort`], and a type that is not a datatype.
    pub(crate) fn ctor(&mut self, ty: Ty, ctor: DefId) -> Result<CtorSort, Unsupported> {
        match self.kind(ty)? {
            SortKind::Adt(ctors) => ctors
                .into_iter()
                .find(|c| c.def == Some(ctor))
                .ok_or_else(|| Unsupported(format!("no constructor {}", self.program.path(ctor)))),
            SortKind::Int { .. }
            | SortKind::Bool
            | SortKind::Str
            | SortKind::Float { .. }
            | SortKind::Seq(_)
            | SortKind::Opaque => Err(Unsupported(format!(
                "{} is not a datatype",
                self.display(ty)
            ))),
        }
    }

    /// How a counterexample writes the values of every datatype used so
    /// far, by the name of each SMT constructor as the solver prints it.
    #[must_use]
    pub(crate) fn ctor_views(&self) -> FxHashMap<String, CtorView> {
        let mut out = FxHashMap::default();
        for info in &self.infos {
            let SortKind::Adt(ctors) = &info.kind else {
                continue;
            };
            for ctor in ctors {
                let name = ctor
                    .def
                    .map_or_else(String::new, |d| self.program.short_name(d).to_owned());
                out.insert(
                    ctor.smt.trim_matches('|').to_owned(),
                    CtorView {
                        name,
                        fields: ctor.fields.iter().map(|f| f.name.clone()).collect(),
                        named: ctor.named,
                    },
                );
            }
        }
        out
    }

    /// `ty` as Cheby writes it, with each user type's module path.
    #[must_use]
    pub(crate) fn display(&self, ty: Ty) -> String {
        let program = self.program;
        let list = |tys: &[Ty]| {
            tys.iter()
                .map(|&t| self.display(t))
                .collect::<Vec<_>>()
                .join(", ")
        };
        match program.kind(ty) {
            TyKind::Named { def, args } => {
                let name = program.path(*def);
                if args.is_empty() {
                    name
                } else {
                    format!("{name}<{}>", list(args))
                }
            }
            TyKind::Tuple(elems) => format!("({})", list(elems)),
            TyKind::Fn { params, ret } => format!("fn({}) -> {}", list(params), self.display(*ret)),
            TyKind::Param(p) => self
                .params
                .get(p)
                .cloned()
                .unwrap_or_else(|| format!("T{}", p.as_u32())),
            TyKind::Dyn { iface, args } => {
                let name = program.path(*iface);
                if args.is_empty() {
                    format!("dyn {name}")
                } else {
                    format!("dyn {name}<{}>", list(args))
                }
            }
            TyKind::Never => "Never".to_owned(),
            TyKind::Error => "?".to_owned(),
        }
    }
}

/// `ty` with each type parameter `i` replaced by `args[i]`; a parameter past
/// `args` stays.
#[must_use]
pub(crate) fn subst(program: &Program<'_>, ty: Ty, args: &[Ty]) -> Ty {
    if args.is_empty() {
        return ty;
    }
    let types = program.types();
    match program.kind(ty) {
        TyKind::Param(p) => usize::try_from(p.as_u32())
            .ok()
            .and_then(|i| args.get(i))
            .copied()
            .unwrap_or(ty),
        TyKind::Named { def, args: inner } => {
            let inner: Vec<Ty> = inner.iter().map(|&t| subst(program, t, args)).collect();
            types.named(*def, inner)
        }
        TyKind::Tuple(elems) => {
            let elems: Vec<Ty> = elems.iter().map(|&t| subst(program, t, args)).collect();
            types.intern(TyKind::Tuple(elems.into()))
        }
        TyKind::Fn { params, ret } => {
            let params: Vec<Ty> = params.iter().map(|&t| subst(program, t, args)).collect();
            types.func(params, subst(program, *ret, args))
        }
        TyKind::Dyn { iface, args: inner } => {
            let inner: Vec<Ty> = inner.iter().map(|&t| subst(program, t, args)).collect();
            types.intern(TyKind::Dyn {
                iface: *iface,
                args: inner.into(),
            })
        }
        TyKind::Never | TyKind::Error => ty,
    }
}

/// Whether the external type or builtin collection `def` has no
/// constructors the prover sees.
#[must_use]
pub(crate) fn is_external(program: &Program<'_>, def: DefId) -> bool {
    matches!(
        program.item(def).map(|item| &item.sig),
        Some(ItemSig::Type(t)) if matches!(t.kind, TypeDefKind::External)
    )
}
