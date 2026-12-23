//! The shared vocabulary of every phase after syntax: ids, names, types,
//! module interfaces and the builtin module (§13.12.1, D-249).
//!
//! - [`IndexVec`] and [`newtype_index!`]: dense ids with no panicking
//!   indexing; a missing id is an [`Ice`] (D-423).
//! - [`Name`], [`Interner`] and [`sym`]: interned identifiers.
//! - [`ModuleId`], [`DefId`], [`ModuleTable`]: what the build contains.
//! - [`Ty`], [`TyKind`], [`TyInterner`]: closed, interned types.
//! - [`ModuleInterface`]: what dependents may know about a module (B8),
//!   with its canonical encoding and hash in [`hash`].
//! - [`builtin`]: the prelude's declarations (H1).
//! - [`InterfaceSet`] and [`DepView`]: the interfaces a module may read,
//!   which are only those of its dependencies (D-246); a recording view
//!   notes the modules it hands out in a [`ReadLog`] (D-955).
//! - [`decode`] and [`artifact`]: the encoding decoded, and the interface
//!   artifact with its hashed section H and its span section S (D-953);
//!   [`check_roundtrip`], the debug round trip (D-954).

use std::fmt;

pub mod artifact;
pub mod builtin;
pub mod decode;
mod def;
pub mod hash;
mod ids;
mod iface;
#[cfg(test)]
mod iface_tests;
mod index;
mod leak;
mod name;
mod reach;
mod refine;
mod roundtrip;
mod set;
mod sigprint;
mod ty;

pub use artifact::{Artifact, read_artifact, write_artifact};
/// The capability of [`FnSig::capability`], and sets of them, for the
/// crates that read interfaces without depending on `cheby_package`
/// (D-2503, D-2686).
pub use cheby_package::{Capabilities, Capability};
pub use decode::{DecodeError, Placement, apply_spans, decode_interface, decode_placed};
pub use def::{DefKind, Namespace, Vis};
pub use hash::{InterfaceHash, encode, encoded_order, hash_encoding, interface_hash};
pub use ids::{
    BUILTIN_MODULE_NAME, DefId, DefIndex, ModuleId, ModuleInfo, ModuleTable, PackageId, ParamIdx,
};
pub use iface::{
    AliasDef, BuiltinType, CHECKED, ConstSig, ContractSig, CtorFields, CtorSig, FnSig, IfaceItem,
    InterfaceCheck, InterfaceDef, InterfaceFnSig, InvariantSig, ItemSig, JsKernel, ModuleInterface,
    ParamSig, RefinementSig, TypeDef, TypeDefKind, TypeHooks, checked_fn, declared_interface_fns,
    interface_fns, structure_visible,
};
pub use index::{Idx, IndexVec};
pub use name::{Interner, Name, sym};
pub use reach::{CONST_SAFE_MODULES, Foreign, ForeignTarget, Reach, const_safe_module};
pub use refine::{PlanCtor, PlanCtors, PlanNode, PlanPart, REBUILD_SHAPES, Refine, WalkPlan};
pub use roundtrip::check_roundtrip;
pub use set::{DepView, InterfaceSet, ReadLog, def_path};
pub use sigprint::{SigOpts, item_signature};
pub use ty::{
    DisplayCx, GenericParam, Generics, ImportNames, Ty, TyInterner, TyKind, display,
    missing_imports, path_text,
};

/// The process-wide tables every phase shares, as `Arc<Globals>`.
#[derive(Debug, Default)]
pub struct Globals {
    pub names: Interner,
    pub types: TyInterner,
}

impl Globals {
    #[must_use]
    pub fn new() -> Self {
        Self {
            names: Interner::new(),
            types: TyInterner::new(),
        }
    }
}

/// An internal compiler error: a broken invariant, never a user error.
/// The driver prints it as `error: internal compiler error: <message>`
/// (D-464).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ice {
    message: String,
}

impl Ice {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Ice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Ice {}
