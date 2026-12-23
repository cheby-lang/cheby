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

use rustc_hash::FxHashMap;

use crate::{DefId, Ice, ParamIdx, Ty, TyInterner, TyKind, builtin};

/// How many shapes of named values one wrapping builds again, at most
/// (D-2823): a type that grows through polymorphic recursion, such as a
/// field `Nested<List<T>>` of `Nested<T>`, has a new shape at every level,
/// and its levels past this many keep their function values as they are.
pub const REBUILD_SHAPES: usize = 64;

/// The checks of a value against a written type that names refined
/// aliases (D-2523, D-2524, D-2718), and the function types in it whose
/// values are wrapped (D-2525, D-2819). A shape holds only what checks or
/// wraps something: a part that does neither is `None`.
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
    /// A function type with a refined alias among its parameter types: a
    /// value that crosses it is wrapped in a closure that checks each
    /// argument against its parameter's shape, then tail-calls the value
    /// (D-2525, D-2819). One entry per parameter, `None` for one that
    /// checks nothing. The result type is not the wrapper's to check.
    Fn(Box<[Option<Refine>]>),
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

    /// A function type whose parameters check `params`, or nothing to
    /// wrap (D-2819).
    #[must_use]
    pub fn fun(params: Vec<Option<Self>>) -> Option<Self> {
        params
            .iter()
            .any(Option::is_some)
            .then(|| Self::Fn(params.into()))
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
            Self::Fn(params) => {
                Self::fun(params.iter().map(|p| p.as_ref().and_then(sub)).collect())
            }
        }
    }

    /// Whether a value that crosses this shape is checked where it
    /// crosses: a refined alias stands outside every function type's
    /// parameters, whose checks are the wrapper's (D-2819).
    ///
    /// This says nothing of the functions in the value. A shape always asks
    /// something, so whether a place asks anything at all is whether it has a
    /// shape, and [`Self::wraps_functions`] and [`Self::takes_functions`] ask
    /// about its functions (D-3021).
    #[must_use]
    pub fn checks_value(&self) -> bool {
        match self {
            Self::Param(_) | Self::Fn(_) => false,
            Self::Check { .. } => true,
            Self::List(inner) | Self::Set(inner) => inner.checks_value(),
            Self::Map { key, value } => [key, value]
                .into_iter()
                .flatten()
                .any(|part| part.checks_value()),
            Self::Tuple(elems) | Self::Named { args: elems, .. } => {
                elems.iter().flatten().any(Self::checks_value)
            }
        }
    }

    /// Whether a value that crosses this shape is wrapped: a function type
    /// with a refined alias among its parameter types stands in it
    /// (D-2525, D-2819).
    #[must_use]
    pub fn wraps_functions(&self) -> bool {
        match self {
            Self::Param(_) => false,
            Self::Fn(_) => true,
            Self::Check { inner, .. } => inner.as_deref().is_some_and(Self::wraps_functions),
            Self::List(inner) | Self::Set(inner) => inner.wraps_functions(),
            Self::Map { key, value } => [key, value]
                .into_iter()
                .flatten()
                .any(|part| part.wraps_functions()),
            Self::Tuple(elems) | Self::Named { args: elems, .. } => {
                elems.iter().flatten().any(Self::wraps_functions)
            }
        }
    }

    /// Whether a function type in this shape takes functions with refined
    /// parameters. The place that reads such a value then relies on more than
    /// the value: what the function calls its argument with. Only the wrapper
    /// checks that, whatever is proved of the calls of the value itself
    /// (D-3020).
    #[must_use]
    pub fn takes_functions(&self) -> bool {
        let mut out = false;
        self.walk(&mut |part| {
            if let Self::Fn(params) = part {
                out |= params.iter().flatten().any(Self::wraps_functions);
            }
        });
        out
    }

    /// The checks of this shape that the place itself makes, without the
    /// function types, whose wrappers check their parameters: what the walk
    /// of D-2524 visits. `None` when nothing is left.
    #[must_use]
    pub fn check_part(&self) -> Option<Self> {
        let part = |inner: &Self| inner.check_part();
        let opt = |inner: &Option<Box<Self>>| inner.as_deref().and_then(part);
        let all = |elems: &[Option<Self>]| -> Vec<Option<Self>> {
            elems.iter().map(|e| e.as_ref().and_then(part)).collect()
        };
        match self {
            Self::Param(p) => Some(Self::Param(*p)),
            Self::Fn(_) => None,
            Self::Check { alias, inner } => Some(Self::check(*alias, opt(inner))),
            Self::List(inner) => Self::list(part(inner)),
            Self::Set(inner) => Self::set(part(inner)),
            Self::Map { key, value } => Self::map(opt(key), opt(value)),
            Self::Tuple(elems) => Self::tuple(all(elems)),
            Self::Named { def, args } => Self::named(*def, all(args)),
        }
    }

    /// The function types of this shape and the parts of the value that
    /// hold them, without the refined aliases checked where the value
    /// crosses: what the wrapping of D-2525 builds again (D-2823). `None` when
    /// nothing is left.
    #[must_use]
    pub fn wrap_part(&self) -> Option<Self> {
        let part = |inner: &Self| inner.wrap_part();
        let opt = |inner: &Option<Box<Self>>| inner.as_deref().and_then(part);
        let all = |elems: &[Option<Self>]| -> Vec<Option<Self>> {
            elems.iter().map(|e| e.as_ref().and_then(part)).collect()
        };
        match self {
            Self::Param(p) => Some(Self::Param(*p)),
            Self::Fn(_) => Some(self.clone()),
            Self::Check { inner, .. } => opt(inner),
            Self::List(inner) => Self::list(part(inner)),
            Self::Set(inner) => Self::set(part(inner)),
            Self::Map { key, value } => Self::map(opt(key), opt(value)),
            Self::Tuple(elems) => Self::tuple(all(elems)),
            Self::Named { def, args } => Self::named(*def, all(args)),
        }
    }

    /// What a value of the declared type `ty` of a field checks, when the
    /// type parameters of the field's type check `args` (D-2524): the
    /// walk follows only the type parameters, since a refined alias written
    /// in the field's type is checked when the value is built. `is_adt`
    /// says whether a named type has constructors to walk into.
    ///
    /// A type that grows as it unfolds, through polymorphic recursion such
    /// as a field `Nested<List<T>>` of `Nested<T>`, gives a new shape at
    /// every level, so a walk asks for a field's shape with the type's
    /// parameters as `args` and fills them at run time ([`WalkPlan`],
    /// D-2768).
    #[must_use]
    pub fn of_ty(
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
            // A field of a function type over the type's parameters is
            // wrapped when the value is built again (D-2823).
            TyKind::Fn { params, .. } => Self::fun(params.iter().map(|&t| of(t)).collect()),
            TyKind::Error | TyKind::Never | TyKind::Dyn { .. } => None,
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
            Self::Tuple(elems) | Self::Named { args: elems, .. } | Self::Fn(elems) => {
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

/// Where a walk finds what a part of a value checks (D-2768): type
/// parameter `i` of the named type around it, which the walk fills at run
/// time, or a node of the [`WalkPlan`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlanPart {
    Param(u32),
    Node(u32),
}

/// What a walk does with a value that a node of a [`WalkPlan`] describes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PlanNode {
    /// Calls the check of the refined alias's condition, `<Alias>$where`.
    Alias(DefId),
    /// A refined alias: the checks of its definition first, then node
    /// `alias`, an [`PlanNode::Alias`] (D-2527).
    Check { alias: u32, inner: Option<PlanPart> },
    /// Each element of a `List`, from the first.
    List(PlanPart),
    /// Each member of a `Set`, in its order.
    Set(PlanPart),
    /// Each key, then the value at it, of a `Map`, in its order.
    Map {
        key: Option<PlanPart>,
        value: Option<PlanPart>,
    },
    /// The fields of a tuple, in order.
    Tuple(Box<[Option<PlanPart>]>),
    /// A value of the named type `def` whose type parameters check
    /// `args`: the fields of its constructor that hold them, in order,
    /// each with what it checks in terms of the type's parameters.
    Named {
        def: DefId,
        args: Box<[Option<PlanPart>]>,
        ctors: Box<[PlanCtor]>,
    },
}

/// The fields of one constructor that a walk visits ([`PlanNode::Named`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlanCtor {
    pub ctor: DefId,
    /// Each field's index and what it checks, in field order: none for a
    /// constructor without such a field.
    pub fields: Box<[(u32, PlanPart)]>,
}

/// The descriptions of the shapes that a walk of a value of a closed shape
/// reaches (D-2768). Each node is a shape whose type parameters are those of
/// the named type around it: a field's node is built once from its type,
/// and the walk fills its parameters from the parent's at run time. So a
/// type that grows through polymorphic recursion, such as a field
/// `Nested<List<T>>` of `Nested<T>`, has a finite plan, and its walk
/// reaches every level.
#[derive(Clone, Default, Debug)]
pub struct WalkPlan {
    pub nodes: Vec<PlanNode>,
    index: FxHashMap<Refine, u32>,
    aliases: FxHashMap<DefId, u32>,
    /// The constructors' fields of a named type, by which of its type
    /// parameters check something.
    layouts: FxHashMap<LayoutKey, Box<[PlanCtor]>>,
}

/// A named type and which of its type parameters check something.
type LayoutKey = (DefId, Box<[bool]>);

/// The constructors of a named type with the declared types of their
/// fields, in tag order, as [`WalkPlan::build`] takes them.
pub type PlanCtors = Vec<(DefId, Vec<Ty>)>;

impl WalkPlan {
    /// The plan of a walk of `root`, a shape without
    /// [`Refine::Param`] leaves, and the part the walk starts with.
    /// `ctors` gives the constructors of a named type with the declared
    /// types of their fields, in tag order; `is_adt` says whether a named
    /// type has constructors.
    ///
    /// # Errors
    ///
    /// What `ctors` returns, or an [`Ice`] if the plan is too large.
    pub fn build(
        root: &Refine,
        types: &TyInterner,
        ctors: &mut dyn FnMut(DefId) -> Result<PlanCtors, Ice>,
        is_adt: &dyn Fn(DefId) -> bool,
    ) -> Result<(Self, PlanPart), Ice> {
        let mut plan = Self::default();
        let mut named = Vec::new();
        let start = plan.part(root, &mut named)?;
        while let Some(id) = named.pop() {
            let Some(PlanNode::Named { def, args, .. }) =
                usize::try_from(id).ok().and_then(|i| plan.nodes.get(i))
            else {
                return Err(Ice::new("a walk plan's named node is missing"));
            };
            let def = *def;
            let mask: Box<[bool]> = args.iter().map(Option::is_some).collect();
            let layout = if let Some(layout) = plan.layouts.get(&(def, mask.clone())) {
                layout.clone()
            } else {
                // The fields' shapes in terms of the type's parameters,
                // those that check nothing left out.
                let params: Vec<Option<Refine>> = (0_u32..)
                    .zip(mask.iter())
                    .map(|(i, &some)| some.then(|| Refine::Param(ParamIdx::from_u32(i))))
                    .collect();
                let mut out = Vec::new();
                for (ctor, tys) in ctors(def)? {
                    let mut fields = Vec::new();
                    for (i, ty) in (0_u32..).zip(tys) {
                        // A function type in a field is wrapped, never
                        // walked (D-2819).
                        if let Some(shape) = Refine::of_ty(types, ty, &params, is_adt)
                            .and_then(|shape| shape.check_part())
                        {
                            fields.push((i, plan.part(&shape, &mut named)?));
                        }
                    }
                    out.push(PlanCtor {
                        ctor,
                        fields: fields.into(),
                    });
                }
                let layout: Box<[PlanCtor]> = out.into();
                plan.layouts.insert((def, mask), layout.clone());
                layout
            };
            if let Some(PlanNode::Named { ctors, .. }) =
                usize::try_from(id).ok().and_then(|i| plan.nodes.get_mut(i))
            {
                *ctors = layout;
            }
        }
        Ok((plan, start))
    }

    /// The part of `shape`, with the node of each named type in it queued
    /// on `named` for its fields.
    fn part(&mut self, shape: &Refine, named: &mut Vec<u32>) -> Result<PlanPart, Ice> {
        if let Refine::Param(p) = shape {
            return Ok(PlanPart::Param(p.as_u32()));
        }
        if let Some(&id) = self.index.get(shape) {
            return Ok(PlanPart::Node(id));
        }
        let node = match shape {
            Refine::Param(_) => return Err(Ice::new("a type parameter as a walk plan's node")),
            Refine::Fn(_) => return Err(Ice::new("a function type as a walk plan's node")),
            Refine::Check { alias, inner } => {
                let inner = match inner {
                    Some(inner) => Some(self.part(inner, named)?),
                    None => None,
                };
                let alias = if let Some(&id) = self.aliases.get(alias) {
                    id
                } else {
                    let id = self.push(PlanNode::Alias(*alias))?;
                    self.aliases.insert(*alias, id);
                    id
                };

                PlanNode::Check { alias, inner }
            }
            Refine::List(inner) => PlanNode::List(self.part(inner, named)?),
            Refine::Set(inner) => PlanNode::Set(self.part(inner, named)?),
            Refine::Map { key, value } => PlanNode::Map {
                key: self.opt(key.as_deref(), named)?,
                value: self.opt(value.as_deref(), named)?,
            },
            Refine::Tuple(elems) => {
                let mut parts = Vec::with_capacity(elems.len());
                for elem in elems {
                    parts.push(self.opt(elem.as_ref(), named)?);
                }
                PlanNode::Tuple(parts.into())
            }
            Refine::Named { def, args } => {
                let mut parts = Vec::with_capacity(args.len());
                for arg in args {
                    parts.push(self.opt(arg.as_ref(), named)?);
                }
                let id = self.push(PlanNode::Named {
                    def: *def,
                    args: parts.into(),
                    ctors: Box::default(),
                })?;
                self.index.insert(shape.clone(), id);
                named.push(id);
                return Ok(PlanPart::Node(id));
            }
        };
        let id = self.push(node)?;
        self.index.insert(shape.clone(), id);
        Ok(PlanPart::Node(id))
    }

    /// [`Self::part`] of a shape that may be missing.
    fn opt(
        &mut self,
        shape: Option<&Refine>,
        named: &mut Vec<u32>,
    ) -> Result<Option<PlanPart>, Ice> {
        shape.map(|shape| self.part(shape, named)).transpose()
    }

    /// Adds `node` and returns its number.
    fn push(&mut self, node: PlanNode) -> Result<u32, Ice> {
        let id = u32::try_from(self.nodes.len()).map_err(|_| Ice::new("a walk plan too large"))?;
        self.nodes.push(node);
        Ok(id)
    }

    /// The node numbered `id`.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the plan has no such node.
    pub fn node(&self, id: u32) -> Result<&PlanNode, Ice> {
        usize::try_from(id)
            .ok()
            .and_then(|i| self.nodes.get(i))
            .ok_or_else(|| Ice::new("a walk plan's node is missing"))
    }

    /// The refined aliases whose conditions the walk checks, each once.
    #[must_use]
    pub fn aliases(&self) -> Vec<DefId> {
        self.nodes
            .iter()
            .filter_map(|node| match node {
                PlanNode::Alias(alias) => Some(*alias),
                PlanNode::Check { .. }
                | PlanNode::List(_)
                | PlanNode::Set(_)
                | PlanNode::Map { .. }
                | PlanNode::Tuple(_)
                | PlanNode::Named { .. } => None,
            })
            .collect()
    }

    /// The constructors of the named types that the walk reads, each
    /// once, in the order of the nodes.
    #[must_use]
    pub fn ctors(&self) -> Vec<DefId> {
        let mut out = Vec::new();
        for node in &self.nodes {
            if let PlanNode::Named { ctors, .. } = node {
                for c in ctors {
                    if !out.contains(&c.ctor) {
                        out.push(c.ctor);
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DefIndex, ModuleId};

    fn def(index: u32) -> DefId {
        DefId::new(ModuleId::from_u32(5), DefIndex::from_u32(index))
    }

    /// A refined alias `Port` as the argument of a type `def`.
    fn root(def: DefId, port: DefId) -> Refine {
        Refine::Named {
            def,
            args: Box::new([Some(Refine::check(port, None))]),
        }
    }

    /// `Nested<T> { Leaf(T), Deeper(Nested<List<T>>) }` grows through
    /// polymorphic recursion, and its plan is finite: every level below the
    /// first is the one node `Nested<List<T>>`, whose parameter the walk
    /// fills from the level above (D-2768, D-2770).
    #[test]
    fn a_type_that_grows_has_a_finite_plan() {
        let types = TyInterner::new();
        let (nested, leaf, deeper, port) = (def(0), def(1), def(2), def(3));
        let t = types.param(ParamIdx::from_u32(0));
        let list_t = types.named(builtin::LIST, [t]);
        let deeper_ty = types.named(nested, [list_t]);
        let mut ctors = |d: DefId| {
            assert_eq!(d, nested);
            Ok(vec![(leaf, vec![t]), (deeper, vec![deeper_ty])])
        };
        let (plan, start) =
            WalkPlan::build(&root(nested, port), &types, &mut ctors, &|d| d == nested).unwrap();
        assert_eq!(start, PlanPart::Node(2));
        assert_eq!(plan.nodes.len(), 5);
        assert_eq!(plan.node(0).unwrap(), &PlanNode::Alias(port));
        assert_eq!(
            plan.node(1).unwrap(),
            &PlanNode::Check {
                alias: 0,
                inner: None
            }
        );
        assert_eq!(plan.node(3).unwrap(), &PlanNode::List(PlanPart::Param(0)));
        let fields = |id| {
            let Ok(PlanNode::Named { ctors, .. }) = plan.node(id) else {
                panic!("node {id} is not a named node");
            };
            ctors.clone()
        };
        let level = fields(2);
        assert_eq!(
            &*level,
            [
                PlanCtor {
                    ctor: leaf,
                    fields: Box::new([(0, PlanPart::Param(0))]),
                },
                PlanCtor {
                    ctor: deeper,
                    fields: Box::new([(0, PlanPart::Node(4))]),
                },
            ]
        );
        assert_eq!(fields(4), level);
        let Ok(PlanNode::Named { args, .. }) = plan.node(4) else {
            panic!("node 4 is not a named node");
        };
        assert_eq!(&**args, [Some(PlanPart::Node(3))]);
        assert_eq!(plan.aliases(), [port]);
        assert_eq!(plan.ctors(), [leaf, deeper]);
    }

    /// `Chain<T> { End, Link(T, Chain<T>) }` passes its parameter on in
    /// place, so the tail's node takes its parameter from the head's
    /// (D-2770).
    #[test]
    fn a_recursive_type_passes_its_parameter_on() {
        let types = TyInterner::new();
        let (chain, end, link, port) = (def(10), def(11), def(12), def(13));
        let t = types.param(ParamIdx::from_u32(0));
        let rest = types.named(chain, [t]);
        let mut ctors = |_| Ok(vec![(end, Vec::new()), (link, vec![t, rest, Ty::INT])]);
        let (plan, start) =
            WalkPlan::build(&root(chain, port), &types, &mut ctors, &|d| d == chain).unwrap();
        assert_eq!(start, PlanPart::Node(2));
        assert_eq!(plan.nodes.len(), 4);
        let Ok(PlanNode::Named { args, ctors, .. }) = plan.node(3) else {
            panic!("node 3 is not a named node");
        };
        assert_eq!(&**args, [Some(PlanPart::Param(0))]);
        let fields: Vec<_> = ctors.iter().map(|c| c.fields.to_vec()).collect();
        assert_eq!(
            fields,
            [
                Vec::new(),
                vec![(0, PlanPart::Param(0)), (1, PlanPart::Node(3))]
            ]
        );
    }

    /// A function type's parameters are the wrapper's to check: the check
    /// part leaves the function type out, the wrap part keeps it whole and
    /// drops the place's own checks, and a field of a function type over a
    /// type's parameter is a function type too (D-2819, D-2823).
    #[test]
    fn a_function_type_splits_into_its_parts() {
        let types = TyInterner::new();
        let port = def(20);
        let check = Refine::check(port, None);
        assert_eq!(Refine::fun(vec![None, None]), None);
        let fun = Refine::fun(vec![None, Some(check.clone())]).unwrap();
        assert!(fun.wraps_functions() && !fun.checks_value());
        let pair = Refine::tuple(vec![Some(check.clone()), Some(fun.clone())]).unwrap();
        assert!(pair.wraps_functions() && pair.checks_value());
        assert_eq!(
            pair.check_part(),
            Refine::tuple(vec![Some(check.clone()), None])
        );
        assert_eq!(
            pair.wrap_part(),
            Refine::tuple(vec![None, Some(fun.clone())])
        );
        assert_eq!(check.wrap_part(), None);
        assert_eq!(fun.check_part(), None);
        let t = types.param(ParamIdx::from_u32(0));
        let field = types.func([t, Ty::INT], Ty::NIL);
        let shape = Refine::of_ty(&types, field, &[Some(check.clone())], &|_| false);
        assert_eq!(shape, Refine::fun(vec![Some(check), None]));
        let mut aliases = Vec::new();
        pair.walk(&mut |part| {
            if let Refine::Check { alias, .. } = part {
                aliases.push(*alias);
            }
        });
        assert_eq!(aliases, [port, port]);
    }
}
