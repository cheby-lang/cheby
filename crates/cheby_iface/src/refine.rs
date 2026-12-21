//! Where the refined aliases of a written type stand in it (§4.4.2,
//! §4.4.3, D-2524, D-2718).
//!
//! A type is closed once its aliases are expanded, so a [`crate::Ty`] no
//! longer says where a refined alias was written. A [`Refine`] does: it is
//! the shape of the checks that a value crossing the written type gets,
//! with the walks of D-2524 into the elements of a `List` or a `Set`, the
//! keys and values of a `Map`, the fields of a tuple and the fields of a
//! named type that hold its type arguments. An alias's definition holds its
//! own shape in the interface, with its type parameters as
//! [`Refine::Param`] leaves, so the place that writes the alias in another
//! module finds what it checks (D-246).

use crate::{DefId, ParamIdx, Ty, TyInterner, TyKind, builtin};

/// The checks of a value against a written type that names refined
/// aliases (D-2523, D-2524, D-2718). A shape holds only what checks
/// something: a part that checks nothing is `None`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Refine {
    /// Type parameter `ParamIdx` of the alias whose definition this shape
    /// is: what a use of the alias writes for it checks here. Only in an
    /// alias's shape, never at a place that checks.
    Param(ParamIdx),
    /// The refined alias `alias`: what its definition checks first, then
    /// its own condition (D-2527).
    Check {
        alias: DefId,
        inner: Option<Box<Refine>>,
    },
    /// Each element of a `List`.
    List(Box<Refine>),
    /// Each element of a `Set`.
    Set(Box<Refine>),
    /// Each key, then its value, of a `Map`.
    Map {
        key: Option<Box<Refine>>,
        value: Option<Box<Refine>>,
    },
    /// The fields of a tuple, in order.
    Tuple(Box<[Option<Refine>]>),
    /// A named type, the builtin `Option` and `Result` included, whose
    /// type arguments hold refined aliases: the fields of each
    /// constructor that hold the type parameters, in declaration order.
    Named {
        def: DefId,
        args: Box<[Option<Refine>]>,
    },
}

impl Refine {
    /// A `List` of `inner`, or nothing to check.
    #[must_use]
    pub fn list(inner: Option<Self>) -> Option<Self> {
        inner.map(|inner| Self::List(Box::new(inner)))
    }

    /// A `Set` of `inner`, or nothing to check.
    #[must_use]
    pub fn set(inner: Option<Self>) -> Option<Self> {
        inner.map(|inner| Self::Set(Box::new(inner)))
    }

    /// A `Map` from `key` to `value`, or nothing to check.
    #[must_use]
    pub fn map(key: Option<Self>, value: Option<Self>) -> Option<Self> {
        (key.is_some() || value.is_some()).then(|| Self::Map {
            key: key.map(Box::new),
            value: value.map(Box::new),
        })
    }

    /// A tuple of `elems`, or nothing to check.
    #[must_use]
    pub fn tuple(elems: Vec<Option<Self>>) -> Option<Self> {
        elems
            .iter()
            .any(Option::is_some)
            .then(|| Self::Tuple(elems.into()))
    }

    /// The named type `def` of `args`, or nothing to check.
    #[must_use]
    pub fn named(def: DefId, args: Vec<Option<Self>>) -> Option<Self> {
        args.iter().any(Option::is_some).then(|| Self::Named {
            def,
            args: args.into(),
        })
    }

    /// The refined alias `alias` whose definition checks `inner`.
    #[must_use]
    pub fn check(alias: DefId, inner: Option<Self>) -> Self {
        Self::Check {
            alias,
            inner: inner.map(Box::new),
        }
    }

    /// This shape with each [`Refine::Param`] `i` replaced by `args[i]`:
    /// what a use of an alias whose definition has this shape checks, when
    /// the use's type arguments check `args`. `None` when nothing is left.
    #[must_use]
    pub fn subst(&self, args: &[Option<Self>]) -> Option<Self> {
        let sub = |inner: &Self| inner.subst(args);
        let sub_opt = |inner: &Option<Box<Self>>| inner.as_deref().and_then(sub);
        match self {
            Self::Param(p) => usize::try_from(p.as_u32())
                .ok()
                .and_then(|i| args.get(i))
                .cloned()
                .flatten(),
            Self::Check { alias, inner } => Some(Self::check(*alias, sub_opt(inner))),
            Self::List(inner) => Self::list(sub(inner)),
            Self::Set(inner) => Self::set(sub(inner)),
            Self::Map { key, value } => Self::map(sub_opt(key), sub_opt(value)),
            Self::Tuple(elems) => {
                Self::tuple(elems.iter().map(|e| e.as_ref().and_then(sub)).collect())
            }
            Self::Named { def, args: inner } => Self::named(
                *def,
                inner.iter().map(|e| e.as_ref().and_then(sub)).collect(),
            ),
        }
    }

    /// What a value of the declared type `ty` of a field checks, when the
    /// type parameters of the field's type check `args` (D-2524): the
    /// walk follows only the type parameters, since a refined alias written
    /// in the field's type is checked when the value is built. `is_adt`
    /// says whether a named type has constructors to walk into.
    ///
    /// A type that grows as it unfolds, through polymorphic recursion such
    /// as a field `Nested<List<T>>` of `Nested<T>`, would need a new walk
    /// at every level: past [`Self::MAX_DEPTH`] nested shapes, the field is
    /// not walked (D-2722).
    #[must_use]
    pub fn of_ty(
        types: &TyInterner,
        ty: Ty,
        args: &[Option<Self>],
        is_adt: &dyn Fn(DefId) -> bool,
    ) -> Option<Self> {
        Self::of_ty_unbounded(types, ty, args, is_adt).filter(|s| s.depth() <= Self::MAX_DEPTH)
    }

    /// How deep a shape that a field's walk reaches may nest
    /// ([`Self::of_ty`]).
    pub const MAX_DEPTH: usize = 32;

    /// How many shapes nest in this one, itself included.
    #[must_use]
    pub fn depth(&self) -> usize {
        let opt = |s: &Option<Box<Self>>| s.as_deref().map_or(0, Self::depth);
        let most = |s: &[Option<Self>]| s.iter().flatten().map(Self::depth).max().unwrap_or(0);
        1_usize.saturating_add(match self {
            Self::Param(_) => 0,
            Self::Check { inner, .. } => opt(inner),
            Self::List(inner) | Self::Set(inner) => inner.depth(),
            Self::Map { key, value } => opt(key).max(opt(value)),
            Self::Tuple(elems) => most(elems),
            Self::Named { args, .. } => most(args),
        })
    }

    /// [`Self::of_ty`] without its bound on depth.
    fn of_ty_unbounded(
        types: &TyInterner,
        ty: Ty,
        args: &[Option<Self>],
        is_adt: &dyn Fn(DefId) -> bool,
    ) -> Option<Self> {
        let of = |ty: Ty| Self::of_ty(types, ty, args, is_adt);
        match types.kind(ty) {
            TyKind::Param(p) => usize::try_from(p.as_u32())
                .ok()
                .and_then(|i| args.get(i))
                .cloned()
                .flatten(),
            TyKind::Named { def, args: targs } => {
                let mut inner = targs.iter().map(|&t| of(t));
                if *def == builtin::LIST {
                    Self::list(inner.next().flatten())
                } else if *def == builtin::SET {
                    Self::set(inner.next().flatten())
                } else if *def == builtin::MAP {
                    let key = inner.next().flatten();
                    Self::map(key, inner.next().flatten())
                } else if is_adt(*def) {
                    Self::named(*def, inner.collect())
                } else {
                    None
                }
            }
            TyKind::Tuple(elems) => Self::tuple(elems.iter().map(|&t| of(t)).collect()),
            TyKind::Error | TyKind::Never | TyKind::Fn { .. } | TyKind::Dyn { .. } => None,
        }
    }

    /// Calls `f` on this shape and each shape inside it, outermost first.
    pub fn walk(&self, f: &mut dyn FnMut(&Self)) {
        f(self);
        match self {
            Self::Param(_) => {}
            Self::Check { inner, .. } => {
                if let Some(inner) = inner {
                    inner.walk(f);
                }
            }
            Self::List(inner) | Self::Set(inner) => inner.walk(f),
            Self::Map { key, value } => {
                for part in [key, value].into_iter().flatten() {
                    part.walk(f);
                }
            }
            Self::Tuple(elems) | Self::Named { args: elems, .. } => {
                for elem in elems.iter().flatten() {
                    elem.walk(f);
                }
            }
        }
    }

    /// The refined aliases whose conditions the shape checks, each once,
    /// in the order of [`Self::walk`].
    #[must_use]
    pub fn aliases(&self) -> Vec<DefId> {
        let mut out = Vec::new();
        self.walk(&mut |shape| {
            if let Self::Check { alias, .. } = shape
                && !out.contains(alias)
            {
                out.push(*alias);
            }
        });
        out
    }

    /// The named types that the shape walks into, each once.
    #[must_use]
    pub fn named_types(&self) -> Vec<DefId> {
        let mut out = Vec::new();
        self.walk(&mut |shape| {
            if let Self::Named { def, .. } = shape
                && !out.contains(def)
            {
                out.push(*def);
            }
        });
        out
    }
}
