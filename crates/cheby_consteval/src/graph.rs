//! A constant's value as a graph of objects, read from its image: what the
//! JavaScript backend prints as code (D-2284).
//!
//! The graph is the image's own form (D-1188): the objects in post-order,
//! children before the objects that hold them. So a caller can build each
//! object from its children in one pass, without recursion, however deep
//! the value is.
//!
//! An image does not tell an `Int` from an `I64`, which are one word on
//! native and a number and a `BigInt` on JS, and names a declared type by
//! its key. [`ConstGraph::annotate`] adds both from the constant's type.

use std::collections::{BTreeMap, HashMap};

use cheby_iface::{BuiltinType, DefId, Ice, ItemSig, Ty, TyKind, TypeDefKind};
use cheby_runtime::image::FIELD_KINDS;
use cheby_runtime::layout::FieldKind;

use crate::ConstTypes;
use crate::range::{ctor_fields, subst};
use crate::refs::Reader;

/// The value of one constant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstGraph {
    /// The constant's path, `module::name`.
    pub path: Box<str>,
    /// The constant's value.
    pub root: ConstRef,
    /// Every object of the value once, children first.
    pub objects: Vec<ConstObject>,
}

/// A use of a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstRef {
    /// A small integer of any integer type; `wide` for an `I64` or a
    /// `U64`, once annotated.
    Int {
        value: i64,
        wide: bool,
    },
    /// The object of this index in [`ConstGraph::objects`].
    Local(usize),
    /// An object of the constant `path`, by its index there.
    Other {
        path: Box<str>,
        index: usize,
    },
    Nil,
    Bool(bool),
    Less,
    Equal,
    Greater,
    None,
    EmptyList,
    /// `Some` of a small integer, `wide` as in [`ConstRef::Int`].
    SomeInt {
        value: i16,
        wide: bool,
    },
}

/// An object of a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstObject {
    String(Box<str>),
    Bytes(Box<[u8]>),
    /// An integer of a signed type that is no [`ConstRef::Int`], `wide` as
    /// there.
    Int {
        value: i64,
        wide: bool,
    },
    /// A `Float`'s bits.
    Float(u64),
    /// An `F32`'s bits.
    F32(u32),
    U64(u64),
    Tuple(Vec<ConstRef>),
    Some(ConstRef),
    Ok(ConstRef),
    Err(ConstRef),
    /// A value of a declared type: the constructor, once annotated, its
    /// index in the type and its fields, in declaration order.
    Ctor {
        ctor: Option<DefId>,
        index: u32,
        fields: Vec<ConstField>,
    },
    List(Vec<ConstRef>),
    /// The entries in the order of the evaluation, which is not the order
    /// that another process iterates them in.
    Map(Vec<(ConstRef, ConstRef)>),
    /// The elements, in the order of the evaluation as for a map.
    Set(Vec<ConstRef>),
}

/// A field of a [`ConstObject::Ctor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstField {
    Value(ConstRef),
    /// A field whose declared type is a scalar: its kind and its bits.
    Raw(FieldKind, u64),
}

impl ConstObject {
    /// What the object holds, in order.
    #[must_use]
    pub fn parts(&self) -> Vec<&ConstRef> {
        match self {
            Self::String(_)
            | Self::Bytes(_)
            | Self::Int { .. }
            | Self::Float(_)
            | Self::F32(_)
            | Self::U64(_) => Vec::new(),
            Self::Some(part) | Self::Ok(part) | Self::Err(part) => vec![part],
            Self::Tuple(parts) | Self::List(parts) | Self::Set(parts) => parts.iter().collect(),
            Self::Map(entries) => entries.iter().flat_map(|(k, v)| [k, v]).collect(),
            Self::Ctor { fields, .. } => fields
                .iter()
                .filter_map(|field| match field {
                    ConstField::Value(part) => Some(part),
                    ConstField::Raw(..) => None,
                })
                .collect(),
        }
    }

    /// [`Self::parts`], to change.
    fn parts_mut(&mut self) -> Vec<&mut ConstRef> {
        match self {
            Self::String(_)
            | Self::Bytes(_)
            | Self::Int { .. }
            | Self::Float(_)
            | Self::F32(_)
            | Self::U64(_) => Vec::new(),
            Self::Some(part) | Self::Ok(part) | Self::Err(part) => vec![part],
            Self::Tuple(parts) | Self::List(parts) | Self::Set(parts) => parts.iter_mut().collect(),
            Self::Map(entries) => entries.iter_mut().flat_map(|(k, v)| [k, v]).collect(),
            Self::Ctor { fields, .. } => fields
                .iter_mut()
                .filter_map(|field| match field {
                    ConstField::Value(part) => Some(part),
                    ConstField::Raw(..) => None,
                })
                .collect(),
        }
    }
}

impl ConstGraph {
    /// Whether another value refers to the object `index` by the constant's
    /// name: the whole value, unless it is a number, whose code is no longer
    /// than a name and which is a bare number as a constant.
    fn is_named(&self, index: usize) -> bool {
        self.root == ConstRef::Local(index)
            && !matches!(
                self.objects.get(index),
                Some(
                    ConstObject::Int { .. }
                        | ConstObject::U64(_)
                        | ConstObject::Float(_)
                        | ConstObject::F32(_)
                )
            )
    }

    /// Copies into this value every part of another constant of `others`
    /// that it shares, but the whole of one other than a number: that has a
    /// name to refer to, and a part has none. No
    /// program can tell a copy from the part.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `others` lacks a constant that the value refers to.
    pub fn absorb(&mut self, others: &BTreeMap<Box<str>, Self>) -> Result<(), Ice> {
        let mut out = Vec::with_capacity(self.objects.len());
        // Where each copied part, and each object of this value, is now.
        let mut copied: HashMap<(Box<str>, usize), usize> = HashMap::new();
        let mut own = Vec::with_capacity(self.objects.len());
        for mut object in std::mem::take(&mut self.objects) {
            for part in object.parts_mut() {
                place(part, &own, others, &mut copied, &mut out)?;
            }
            own.push(out.len());
            out.push(object);
        }
        place(&mut self.root, &own, others, &mut copied, &mut out)?;
        self.objects = out;
        Ok(())
    }

    /// Adds what only the types tell (module docs): `ty` is the constant's
    /// type.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the value is not of that type.
    pub fn annotate(&mut self, ty: Ty, types: &ConstTypes<'_>) -> Result<(), Ice> {
        let mut found: Vec<Option<Ty>> = vec![None; self.objects.len()];
        annotate_ref(&mut self.root, ty, types, &mut found)?;
        // Every object comes after its parts, so its own type is known
        // when the walk from the end meets it.
        for (at, object) in self.objects.iter_mut().enumerate().rev() {
            let ty = found
                .get(at)
                .copied()
                .flatten()
                .ok_or_else(|| Ice::new("an object of a constant that nothing holds"))?;
            annotate_object(object, ty, types, &mut found)?;
        }
        Ok(())
    }
}

/// Points `part` to its place in `out`: an object of the value itself
/// moved as `own` says, and a part of another constant is copied, with what
/// it holds.
fn place(
    part: &mut ConstRef,
    own: &[usize],
    others: &BTreeMap<Box<str>, ConstGraph>,
    copied: &mut HashMap<(Box<str>, usize), usize>,
    out: &mut Vec<ConstObject>,
) -> Result<(), Ice> {
    let lost = || Ice::new("a constant's value refers to an object that does not exist");
    match part {
        ConstRef::Local(index) => *index = *own.get(*index).ok_or_else(lost)?,
        ConstRef::Other { path, index } => {
            let graph = others.get(path).ok_or_else(lost)?;
            if !graph.is_named(*index) {
                *part = ConstRef::Local(copy(graph, *index, others, copied, out)?);
            }
        }
        ConstRef::Int { .. }
        | ConstRef::Nil
        | ConstRef::Bool(_)
        | ConstRef::Less
        | ConstRef::Equal
        | ConstRef::Greater
        | ConstRef::None
        | ConstRef::EmptyList
        | ConstRef::SomeInt { .. } => {}
    }
    Ok(())
}

/// Copies the object `index` of `graph` and what it holds into `out`, each
/// once, and gives its place there.
fn copy(
    graph: &ConstGraph,
    index: usize,
    others: &BTreeMap<Box<str>, ConstGraph>,
    copied: &mut HashMap<(Box<str>, usize), usize>,
    out: &mut Vec<ConstObject>,
) -> Result<usize, Ice> {
    let lost = || Ice::new("a constant's value refers to an object that does not exist");
    // Depth first with a stack of its own, since a value may be deep. An
    // object is copied when everything that it holds has its place.
    let mut work = vec![(graph, index)];
    while let Some(&(graph, index)) = work.last() {
        let key = (graph.path.clone(), index);
        if copied.contains_key(&key) {
            work.pop();
            continue;
        }
        let mut object = graph.objects.get(index).ok_or_else(lost)?.clone();
        let waiting = work.len();
        for part in object.parts_mut() {
            let (graph, index) = match part {
                ConstRef::Local(index) => (graph, *index),
                ConstRef::Other { path, index } => {
                    let other = others.get(path).ok_or_else(lost)?;
                    if other.is_named(*index) {
                        continue;
                    }
                    (other, *index)
                }
                ConstRef::Int { .. }
                | ConstRef::Nil
                | ConstRef::Bool(_)
                | ConstRef::Less
                | ConstRef::Equal
                | ConstRef::Greater
                | ConstRef::None
                | ConstRef::EmptyList
                | ConstRef::SomeInt { .. } => continue,
            };
            match copied.get(&(graph.path.clone(), index)) {
                Some(&at) => *part = ConstRef::Local(at),
                None => work.push((graph, index)),
            }
        }
        if work.len() == waiting {
            work.pop();
            copied.insert(key, out.len());
            out.push(object);
        }
    }
    copied
        .get(&(graph.path.clone(), index))
        .copied()
        .ok_or_else(lost)
}

/// The type behind the aliases of `ty`.
pub(crate) fn unaliased(mut ty: Ty, types: &ConstTypes<'_>) -> Result<Ty, Ice> {
    while let TyKind::Named { def, args } = types.types.kind(ty) {
        let Some(item) = (types.item)(*def) else {
            break;
        };
        let ItemSig::Alias(alias) = &item.sig else {
            break;
        };
        ty = subst(types.types, alias.target, args)?;
    }
    Ok(ty)
}

/// The built-in type that `ty` is, with its arguments.
fn builtin<'a>(ty: Ty, types: &ConstTypes<'a>) -> Option<(&'a BuiltinType, &'a [Ty])> {
    let TyKind::Named { def, args } = types.types.kind(ty) else {
        return None;
    };
    match &(types.item)(*def)?.sig {
        ItemSig::Type(def) => match &def.kind {
            TypeDefKind::Builtin(builtin) => Some((builtin, args)),
            TypeDefKind::Adt { .. } | TypeDefKind::External => None,
        },
        ItemSig::Fn(_)
        | ItemSig::Ctor(_)
        | ItemSig::Alias(_)
        | ItemSig::Const(_)
        | ItemSig::Interface(_)
        | ItemSig::InterfaceFn(_)
        | ItemSig::Test
        | ItemSig::Error => None,
    }
}

/// Whether `ty` is an integer type of 64 bits other than `Int`.
fn is_wide(ty: Ty, types: &ConstTypes<'_>) -> Result<bool, Ice> {
    Ok(matches!(
        builtin(unaliased(ty, types)?, types),
        Some((BuiltinType::I64 | BuiltinType::U64, _))
    ))
}

/// Annotates a use of a value of type `ty`, and notes the type of the
/// object that it names in `found`.
fn annotate_ref(
    part: &mut ConstRef,
    ty: Ty,
    types: &ConstTypes<'_>,
    found: &mut [Option<Ty>],
) -> Result<(), Ice> {
    match part {
        ConstRef::Int { wide, .. } => *wide = is_wide(ty, types)?,
        ConstRef::SomeInt { wide, .. } => {
            *wide = is_wide(argument(ty, 0, types)?, types)?;
        }
        ConstRef::Local(index) => {
            if let Some(slot) = found.get_mut(*index) {
                *slot = Some(ty);
            }
        }
        ConstRef::Other { .. }
        | ConstRef::Nil
        | ConstRef::Bool(_)
        | ConstRef::Less
        | ConstRef::Equal
        | ConstRef::Greater
        | ConstRef::None
        | ConstRef::EmptyList => {}
    }
    Ok(())
}

/// The type argument `n` of `ty`.
fn argument(ty: Ty, n: usize, types: &ConstTypes<'_>) -> Result<Ty, Ice> {
    match types.types.kind(unaliased(ty, types)?) {
        TyKind::Named { args, .. } => args.get(n).copied(),
        TyKind::Error
        | TyKind::Never
        | TyKind::Param(_)
        | TyKind::Tuple(_)
        | TyKind::Fn { .. }
        | TyKind::Dyn { .. } => None,
    }
    .ok_or_else(|| Ice::new("a constant's value is not of its type"))
}

/// Annotates an object of type `ty` and its parts.
fn annotate_object(
    object: &mut ConstObject,
    ty: Ty,
    types: &ConstTypes<'_>,
    found: &mut [Option<Ty>],
) -> Result<(), Ice> {
    let mismatch = || Ice::new("a constant's value is not of its type");
    match object {
        ConstObject::String(_)
        | ConstObject::Bytes(_)
        | ConstObject::Float(_)
        | ConstObject::F32(_)
        | ConstObject::U64(_) => {}
        ConstObject::Int { wide, .. } => *wide = is_wide(ty, types)?,
        ConstObject::Tuple(parts) => {
            let TyKind::Tuple(tys) = types.types.kind(unaliased(ty, types)?) else {
                return Err(mismatch());
            };
            for (part, &ty) in parts.iter_mut().zip(tys) {
                annotate_ref(part, ty, types, found)?;
            }
        }
        ConstObject::Some(part) | ConstObject::Ok(part) => {
            annotate_ref(part, argument(ty, 0, types)?, types, found)?;
        }
        ConstObject::Err(part) => {
            annotate_ref(part, argument(ty, 1, types)?, types, found)?;
        }
        ConstObject::List(parts) | ConstObject::Set(parts) => {
            let element = argument(ty, 0, types)?;
            for part in parts {
                annotate_ref(part, element, types, found)?;
            }
        }
        ConstObject::Map(entries) => {
            let (key, value) = (argument(ty, 0, types)?, argument(ty, 1, types)?);
            for (k, v) in entries {
                annotate_ref(k, key, types, found)?;
                annotate_ref(v, value, types, found)?;
            }
        }
        ConstObject::Ctor {
            ctor,
            index,
            fields,
        } => {
            let TyKind::Named { def, args } = types.types.kind(unaliased(ty, types)?) else {
                return Err(mismatch());
            };
            let item = (types.item)(*def).ok_or_else(mismatch)?;
            let ItemSig::Type(type_def) = &item.sig else {
                return Err(mismatch());
            };
            let TypeDefKind::Adt { ctors } = &type_def.kind else {
                return Err(mismatch());
            };
            for &at in ctors {
                let at = DefId::new(def.module, at);
                let (tag, tys) = ctor_fields(types, at, args)?;
                if tag != *index {
                    continue;
                }
                *ctor = Some(at);
                for (field, ty) in fields.iter_mut().zip(tys) {
                    if let ConstField::Value(part) = field {
                        annotate_ref(part, ty, types, found)?;
                    }
                }
            }
            if ctor.is_none() {
                return Err(mismatch());
            }
        }
    }
    Ok(())
}

/// The value that the stored image `bytes` describes, or `None` when they
/// are not a stored image of format 1 (an in-process one included).
#[must_use]
pub fn const_graph(bytes: &[u8]) -> Option<ConstGraph> {
    let mut r = Reader::new(bytes);
    if r.take(4)? != b"CHBV" || r.byte()? != 1 {
        return None;
    }
    let path = r.text()?.into();
    let count = r.count()?;
    let root = reference(&mut r, count)?;
    let mut objects = Vec::with_capacity(count);
    for at in 0..count {
        // An object holds only objects before it.
        objects.push(object(&mut r, at)?);
    }
    r.is_done().then_some(ConstGraph {
        path,
        root,
        objects,
    })
}

/// One reference, to an object of this image only below `limit`.
fn reference(r: &mut Reader<'_>, limit: usize) -> Option<ConstRef> {
    Some(match r.byte()? {
        0 => ConstRef::Int {
            value: cheby_runtime::abi::untag_int(bits(r)?),
            wide: false,
        },
        1 => {
            let index = usize::try_from(r.number()?).ok()?;
            if index >= limit {
                return None;
            }
            ConstRef::Local(index)
        }
        2 => match r.byte()? {
            0 => ConstRef::Nil,
            1 => ConstRef::Bool(false),
            2 => ConstRef::Bool(true),
            3 => ConstRef::Less,
            4 => ConstRef::Equal,
            5 => ConstRef::Greater,
            6 => ConstRef::None,
            7 => ConstRef::EmptyList,
            8 => ConstRef::SomeInt {
                value: i16::from_le_bytes(r.take(2)?.try_into().ok()?),
                wide: false,
            },
            _ => return None,
        },
        3 => ConstRef::Other {
            path: r.text()?.into(),
            index: usize::try_from(r.number()?).ok()?,
        },
        _ => return None,
    })
}

/// `n` references.
fn references(r: &mut Reader<'_>, n: usize, limit: usize) -> Option<Vec<ConstRef>> {
    (0..n).map(|_| reference(r, limit)).collect()
}

/// Eight bytes as a number.
fn bits(r: &mut Reader<'_>) -> Option<u64> {
    Some(u64::from_le_bytes(r.take(8)?.try_into().ok()?))
}

/// The object of index `at`.
fn object(r: &mut Reader<'_>, at: usize) -> Option<ConstObject> {
    Some(match r.byte()? {
        1 => ConstObject::String(r.text()?.into()),
        2 => {
            let n = r.count()?;
            ConstObject::Bytes(r.take(n)?.into())
        }
        3 => ConstObject::Int {
            value: bits(r)?.cast_signed(),
            wide: false,
        },
        4 => ConstObject::Float(bits(r)?),
        5 => ConstObject::F32(u32::try_from(bits(r)?).ok()?),
        6 => ConstObject::U64(bits(r)?),
        7 => {
            let n = r.count()?;
            ConstObject::Tuple(references(r, n, at)?)
        }
        8 => ConstObject::Some(reference(r, at)?),
        9 => ConstObject::Ok(reference(r, at)?),
        10 => ConstObject::Err(reference(r, at)?),
        11 => {
            let _type_key = r.take(8)?;
            let index = u32::try_from(r.number()?).ok()?;
            let n = r.count()?;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                let kind = *FIELD_KINDS.get(usize::from(r.byte()?))?;
                fields.push(if kind == FieldKind::Value {
                    ConstField::Value(reference(r, at)?)
                } else {
                    ConstField::Raw(kind, bits(r)?)
                });
            }
            ConstObject::Ctor {
                ctor: None,
                index,
                fields,
            }
        }
        12 => {
            let n = r.count()?;
            ConstObject::List(references(r, n, at)?)
        }
        13 => {
            let n = r.count()?;
            let entries = (0..n).map(|_| Some((reference(r, at)?, reference(r, at)?)));
            ConstObject::Map(entries.collect::<Option<_>>()?)
        }
        14 => {
            let n = r.count()?;
            ConstObject::Set(references(r, n, at)?)
        }
        _ => return None,
    })
}
