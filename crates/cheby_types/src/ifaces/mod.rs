//! Interfaces (chapter 8, C8-C11): satisfaction, dictionaries, operators
//! through interfaces, `Show`, `dyn` conversions and interface
//! declarations.
//!
//! Satisfaction follows §8.2: a type satisfies an interface when the
//! module that declares it has, for each function of
//! [`cheby_iface::interface_fns`], a function with the matching signature
//! that is at least as visible as the type (D-061, D-164). Builtin types
//! look in their home module (D-447), tuples follow the built-in rule
//! (D-167), and `dyn J` satisfies `J` and the interfaces it embeds (§8.6).
//! The key functions of `std::context` never count (D-1593).
//! A builtin type's home module that the checked module cannot read gives
//! E0063 with a note naming the module to import (D-489).
//!
//! The checker calls these functions at the end of a top-level body, when
//! types are closed (D-234). Conventions:
//!
//! - **`Ty::ERROR`.** A type that contains an error (already reported)
//!   satisfies everything, silently. The result is a placeholder
//!   ([`Dict::Impl`] without functions, [`OpImpl::Builtin`], or
//!   [`Callee::Iface`] with that dictionary). The body already has an
//!   error, so its THIR is never returned. The same holds for a
//!   satisfying function or interface function whose signature had an
//!   error.
//! - **`Never`.** `Never` is declared in no module, so, like a function
//!   type, it satisfies only empty interfaces (D-492).
//!   Where an expected type exists, a `Never` expression has already
//!   taken it (§3.12.5), so this matters only for `Never`-typed values
//!   with no expected type, such as `"{panic}"`.
//! - **`Self` position.** An interface call resolves `Self` from the
//!   argument in the first parameter that mentions `Self`
//!   (`self_param`, D-173). Interface signatures use `ParamIdx` 0 for
//!   `Self`.
//! - **Type parameters** of the enclosing item satisfy only their bounds
//!   and the interfaces those embed ([`Dict::Param`],
//!   [`Dict::Embedded`]), plus empty interfaces.
//! - **Descriptors.** A dictionary built for a type ([`Dict::Impl`]) and
//!   passed somewhere carries that type's descriptor (§8.5.1, D-236). A
//!   type parameter's descriptor comes from one of its bounds, so a
//!   dictionary for a type that mentions an unbounded parameter cannot be
//!   built: E0065, for conversions to `dyn` as the spec says, and also
//!   for dictionaries passed for bounds (D-502).
//!   The top-level callee of an operator, interpolation or interface call
//!   is not a dictionary and needs no descriptor.
//! - **Queries.** [`crate::satisfaction`] runs the same solver with
//!   [`IfaceCx::query`] set, over a view of every loaded module (D-1386).

mod decls;
mod diag;
mod solve;
#[cfg(test)]
mod tests;
pub(crate) mod tyutil;

use cheby_iface::{
    Capability, DefId, Generics, Ice, ModuleId, Name, ParamIdx, Ty, TyInterner, Vis,
};

pub(crate) use decls::{check_interface_decls, check_object_safe};
pub(crate) use diag::{reason_text, unsatisfied_diagnostic};

use crate::TypesInput;
use crate::thir::{BinOpKind, Callee, Dict, OpImpl};

/// What the interface functions need from the place they are called.
#[derive(Clone, Copy, Debug)]
pub(crate) struct IfaceCx<'a> {
    pub input: &'a TypesInput<'a>,
    /// The checked module's own interface.
    pub own: &'a cheby_iface::ModuleInterface,
    /// The enclosing top-level item's generics: the bounds of its `Param`
    /// types.
    pub generics: &'a Generics,
    /// Whether this is a query and not a check (D-1386). A query asks
    /// whether the functions exist and passes no dictionary, so a missing
    /// descriptor (E0065) does not apply.
    pub query: bool,
}

/// Why a type does not satisfy an interface or provide an operator, for
/// a diagnostic or the answer of a query.
#[derive(Clone, Debug, PartialEq)]
pub struct Unsatisfied {
    /// The type that does not satisfy the requirement.
    pub ty: Ty,
    /// What was required of it.
    pub want: Want,
    /// Why not.
    pub reason: Reason,
}

/// A requirement on a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// Every function of an interface (§8.2).
    Iface(DefId),
    /// The function behind an operator, found by name and signature in the
    /// operand type's module (§8.7, D-169).
    Op(OpFn),
}

/// The functions behind the overloadable operators (§8.7, D-118).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpFn {
    /// `add`, behind `+`.
    Add,
    /// `sub`, behind `-`.
    Sub,
    /// `mul`, behind `*`.
    Mul,
    /// `div`, behind `/`.
    Div,
    /// `rem`, behind `%` (D-2105).
    Rem,
    /// `neg`, behind unary `-`.
    Neg,
    /// `compare`, behind `<`, `<=`, `>` and `>=`.
    Compare,
}

impl OpFn {
    /// The function behind binary operator `op`, if it is overloadable.
    #[must_use]
    pub(crate) const fn of_binary(op: BinOpKind) -> Option<Self> {
        Some(match op {
            BinOpKind::Add => Self::Add,
            BinOpKind::Sub => Self::Sub,
            BinOpKind::Mul => Self::Mul,
            BinOpKind::Div => Self::Div,
            BinOpKind::Rem => Self::Rem,
            BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge => Self::Compare,
            BinOpKind::Or
            | BinOpKind::And
            | BinOpKind::Eq
            | BinOpKind::Ne
            | BinOpKind::BitOr
            | BinOpKind::BitXor
            | BinOpKind::BitAnd
            | BinOpKind::Shl
            | BinOpKind::Shr => return None,
        })
    }

    /// The function's name, such as `add`.
    #[must_use]
    pub(crate) const fn fn_name(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Sub => "sub",
            Self::Mul => "mul",
            Self::Div => "div",
            Self::Rem => "rem",
            Self::Neg => "neg",
            Self::Compare => "compare",
        }
    }

    /// The name of its interface in `std::ops`, such as `Add`.
    #[must_use]
    pub(crate) const fn iface_name(self) -> &'static str {
        match self {
            Self::Add => "Add",
            Self::Sub => "Sub",
            Self::Mul => "Mul",
            Self::Div => "Div",
            Self::Rem => "Rem",
            Self::Neg => "Neg",
            Self::Compare => "Compare",
        }
    }
}

/// Why a requirement is not met. Nested reasons explain conditional
/// conformance and tuples.
#[derive(Clone, Debug, PartialEq)]
pub enum Reason {
    /// The type's module has no function `name`, or the name is not a
    /// function.
    Missing {
        /// The function's name.
        name: Name,
        /// The interface function, if any.
        func: Option<DefId>,
        /// The function type it must have, with `Self` replaced.
        required: Ty,
        /// The module looked in.
        module: ModuleId,
    },
    /// `found` has the right signature but is less visible than the type
    /// (D-164, ADR-0034).
    LessVisible {
        /// The function that would count.
        found: DefId,
        /// The interface function, if any.
        func: Option<DefId>,
        /// The type's visibility.
        type_vis: Vis,
    },
    /// `found` is a function that carries `@std_initializer`, today
    /// `std::context::key` and `std::context::key_without_default`, which
    /// never counts: a key is made only by the call that is a constant's
    /// whole initializer (D-1593, D-1599).
    KeyFunction {
        /// The key function of that name.
        found: DefId,
        /// The interface function, if any.
        func: Option<DefId>,
    },
    /// `found` is a function that carries `@std_call_site` without
    /// `counts`, as the log functions of `std::log` do, which never counts:
    /// the compiler passes it the place of its call, and a call through an
    /// interface has no place to pass (D-1630, D-2519).
    CallSiteFunction {
        /// The call-site function of that name.
        found: DefId,
        /// The interface function, if any.
        func: Option<DefId>,
    },
    /// `found` is a gated function of std, which carries
    /// `@std_capability`, as `process::run` does, and never counts: a call
    /// through an interface would reach it from a package that does not
    /// name it, and so without its capability (D-2503, D-2504).
    GatedFunction {
        /// The gated function of that name.
        found: DefId,
        /// The interface function, if any.
        func: Option<DefId>,
        /// The capability it needs.
        capability: Capability,
    },
    /// `found` has the wrong signature: `actual` instead of `required`.
    Signature {
        /// The function of that name.
        found: DefId,
        /// The interface function, if any.
        func: Option<DefId>,
        /// The function type it must have, with `Self` replaced.
        required: Ty,
        /// Its function type, with its own type parameters.
        actual: Ty,
    },
    /// The home module `std::<home>` of a builtin type is not readable
    /// from the checked module (D-447, D-489).
    HomeNotInDeps {
        /// The home module's last segment.
        home: &'static str,
    },
    /// The type is declared in no module: a tuple (for interfaces other
    /// than `Show` and `Compare`), a function type, `Never`, or a `dyn`
    /// value used with an operator.
    NoModule,
    /// A type parameter none of whose bounds gives the requirement.
    Param {
        /// The type parameter.
        param: ParamIdx,
    },
    /// `dyn has`, which satisfies only `has` and what it embeds.
    Dyn {
        /// The interface of the `dyn` type.
        has: DefId,
    },
    /// Element `index` of a tuple does not satisfy the interface.
    Element {
        /// The element's position, from zero.
        index: usize,
        /// Why the element does not.
        inner: Box<Unsatisfied>,
    },
    /// The satisfying function `found` has a bound on its type parameter
    /// `param` that the instantiation does not meet (D-064).
    Bound {
        /// The satisfying function.
        found: DefId,
        /// Its type parameter.
        param: ParamIdx,
        /// Why the type argument does not meet the bound.
        inner: Box<Unsatisfied>,
    },
    /// The satisfying function `found` has the type parameter `param`,
    /// which matching its `Self` parameter against the type leaves
    /// undetermined (D-504).
    Undetermined {
        /// The function that would count.
        found: DefId,
        /// Its undetermined type parameter.
        param: ParamIdx,
        /// Its function type, with its own type parameters.
        actual: Ty,
    },
    /// The type mentions the type parameter `param`, which has no bound to
    /// supply its descriptor (D-236): E0065.
    Descriptor {
        /// The type parameter.
        param: ParamIdx,
    },
    /// The requirement nests too deep for the solver.
    TooDeep,
}

/// What required the interface, for the wording of E0063 and E0065.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    /// A bound of the type parameter of a called function.
    Bound { callee: DefId },
    /// `{x}` interpolation (`Show`, D-086).
    Interpolation,
    /// A conversion to `dyn`.
    Dyn,
    /// An operator through its interface (§8.7).
    Operator(BinOpKind),
    /// Unary `-` (`Neg`).
    Neg,
    /// An interface-qualified call `I::f(…)` (§8.5).
    IfaceCall { iface_fn: DefId },
}

/// Whether `ty` satisfies `iface`, with the dictionary that proves it: a
/// bound of a called function (one dictionary per bound), and
/// the `Show` of an entry point's error type, which is optional there
/// (D-182), so it never needs a diagnostic.
///
/// # Errors
///
/// An [`Ice`] if an interface or type cannot be read.
pub(crate) fn satisfy(
    cx: &IfaceCx<'_>,
    ty: Ty,
    iface: DefId,
) -> Result<Result<Dict, Unsatisfied>, Ice> {
    cx.satisfy_ty(ty, iface, 0)
}

/// The callee of the interface function `iface_fn` for `Self` =
/// `self_ty` (§8.5, D-173): [`Callee::Fn`] for a nominal type, which must
/// satisfy the whole interface, [`Callee::Iface`] for a type parameter or
/// a tuple, [`Callee::Dyn`] for `dyn`. `self_ty` is the type of the
/// argument in the first `Self` position (`self_param`).
///
/// # Errors
///
/// An [`Ice`] if `iface_fn` is not an interface function, or an interface
/// or type cannot be read.
pub(crate) fn iface_call(
    cx: &IfaceCx<'_>,
    iface_fn: DefId,
    self_ty: Ty,
) -> Result<Result<Callee, Unsatisfied>, Ice> {
    cx.iface_call(iface_fn, self_ty)
}

/// The dictionary behind a call of the interface function `iface_fn` whose
/// arguments have the types `args`, when `Self` is a nominal type: the one
/// [`iface_call`] built to check that the type satisfies the whole
/// interface before it kept only the called function (§8.5). The warnings
/// pass counts its functions as used (D-1552). `None` for any other `Self`,
/// whose callee holds its dictionary, and when the type does not satisfy
/// the interface.
///
/// # Errors
///
/// An [`Ice`] if `iface_fn` is not an interface function, or an interface
/// or type cannot be read.
pub(crate) fn iface_call_dict(
    cx: &IfaceCx<'_>,
    iface_fn: DefId,
    args: &[Ty],
) -> Result<Option<Dict>, Ice> {
    cx.iface_call_dict(iface_fn, args)
}

/// How the binary operator `op` is implemented on operands of type `ty`
/// (§5.4, §8.7): [`OpImpl::Builtin`] on the built-in numeric types, else a
/// call of the type's `add`, `sub`, `mul`, `div`, `rem` or `compare`, found by
/// name and signature in its module (no dependency on `std::ops`, D-169),
/// through a bound for a type parameter, and by the tuple rule for
/// comparisons of tuples. Operators that cannot be overloaded (`==`,
/// `%`, the bitwise ones, …) are always [`OpImpl::Builtin`]: whether they
/// apply to `ty` is the caller's check (E0072).
///
/// # Errors
///
/// An [`Ice`] if an interface or type cannot be read.
pub(crate) fn operator(
    cx: &IfaceCx<'_>,
    op: BinOpKind,
    ty: Ty,
) -> Result<Result<OpImpl, Unsatisfied>, Ice> {
    match OpFn::of_binary(op) {
        Some(op_fn) => cx.op_impl(op_fn, ty),
        None => Ok(Ok(OpImpl::Builtin)),
    }
}

/// How unary `-` is implemented on `ty`: built in on the numeric types,
/// else the type's `neg`.
///
/// # Errors
///
/// An [`Ice`] if an interface or type cannot be read.
pub(crate) fn negation(cx: &IfaceCx<'_>, ty: Ty) -> Result<Result<OpImpl, Unsatisfied>, Ice> {
    cx.op_impl(OpFn::Neg, ty)
}

/// The `show` to call for `{x}` with `x: ty` (D-086): the type's `show`
/// for a nominal type (`String` included), through the bound for a type
/// parameter, by the built-in rule for a tuple, dynamically for
/// `dyn Show` or a `dyn` of an interface that embeds it.
///
/// # Errors
///
/// An [`Ice`] if an interface or type cannot be read.
pub(crate) fn show(cx: &IfaceCx<'_>, ty: Ty) -> Result<Result<Callee, Unsatisfied>, Ice> {
    cx.iface_call(cheby_iface::builtin::SHOW_FN, ty)
}

/// The dictionary that packages a value of type `from` as `dyn iface`
/// (§8.6): [`Dict::Dyn`] for a `dyn J` value where `J` is `iface` or
/// embeds it (not repackaged), else the dictionary of [`satisfy`]. A
/// `dyn J` value converts to `dyn` of an empty interface too, keeping its
/// descriptor (§8.6.1); its dictionary is an empty [`Dict::Impl`] for the
/// type `dyn J`. Every type parameter that `from` mentions needs a bound,
/// which supplies its descriptor (D-236): otherwise E0065.
///
/// # Errors
///
/// An [`Ice`] if an interface or type cannot be read.
pub(crate) fn dyn_coerce(
    cx: &IfaceCx<'_>,
    from: Ty,
    iface: DefId,
) -> Result<Result<Dict, Unsatisfied>, Ice> {
    cx.satisfy_ty(from, iface, 0)
}

/// Whether a parameter of type `param`, read with its function's type
/// parameters as variables, accepts an argument of type `arg`. It is the
/// one-way match of satisfaction, so `arg`'s own parameters are rigid, a
/// repeated variable must match the same type, and neither bounds nor a
/// conversion to `dyn` count.
///
/// # Errors
///
/// An [`Ice`] if a type parameter's index is out of range.
pub fn accepts(types: &TyInterner, param: Ty, arg: Ty) -> Result<bool, Ice> {
    Ok(accepts_binding(types, param, arg)?.is_some())
}

/// [`accepts`], with what the match bound: when `param` accepts `arg`,
/// the type each of its function's type parameters stands for, by index,
/// and `None` for one `param` does not mention. So a caller can test the
/// bounds that [`accepts`] leaves out. `None` when it does not accept.
///
/// # Errors
///
/// An [`Ice`] if a type parameter's index is out of range.
pub fn accepts_binding(
    types: &TyInterner,
    param: Ty,
    arg: Ty,
) -> Result<Option<Vec<Option<Ty>>>, Ice> {
    let top = tyutil::params_of(types, param)
        .iter()
        .map(|p| p.as_u32())
        .max();
    let slots = match top {
        Some(top) => usize::try_from(top)
            .map_err(|_| Ice::new("too many type parameters"))?
            .saturating_add(1),
        None => 0,
    };
    let mut bound = vec![None; slots];
    Ok(tyutil::match_ty(types, param, arg, &mut bound)?.then_some(bound))
}

/// `Self` in interface signatures.
const SELF: ParamIdx = ParamIdx::from_u32(0);

/// Whether `ty` is one of the built-in numeric types, whose operators are
/// built in (§5.4.2).
#[must_use]
pub(crate) fn is_builtin_numeric(ty: Ty) -> bool {
    [
        Ty::INT,
        Ty::FLOAT,
        Ty::I8,
        Ty::I16,
        Ty::I32,
        Ty::I64,
        Ty::U8,
        Ty::U16,
        Ty::U32,
        Ty::U64,
        Ty::F32,
    ]
    .contains(&ty)
}
