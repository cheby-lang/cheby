//! Every provider and resolver of W11 (G1 plan §1.6, §4.2) and W13's
//! refactors (G2 plan §1.5), each in its package's file. Packages fill
//! their own files and never edit this list.
//!
//! The frame calls the providers in this order, then sorts their actions
//! by X §6.2's order.

use super::{ActionId, Provide, Resolve, generic};
use crate::features::ide::{
    explain, fill_arms, fixes, generate, habits, imports_actions, json_code, refactor, stubs,
};

/// Each provider, by the name of the file that fills it.
pub(crate) const PROVIDERS: &[(&str, Provide)] = &[
    ("generic", generic::provide),
    ("declare", generic::declare),
    ("field_path", generic::use_field_path),
    ("imports_actions", imports_actions::provide),
    ("fill_arms", fill_arms::provide),
    ("stubs", stubs::provide),
    ("generate", generate::provide),
    ("json_code", json_code::provide),
    ("fix_all", generic::fix_all),
    ("habits", habits::provide),
    ("refactor", refactor::provide),
    ("explain", explain::provide),
    ("fixes", fixes::provide),
];

/// The resolver of `id`. Explain carries a command and no id, so it has
/// none (D-1733).
pub(crate) const fn resolver(id: &ActionId) -> Resolve {
    match id {
        ActionId::Fix { .. } => fixes::resolve,
        ActionId::AddImport { .. } | ActionId::RemoveImport | ActionId::OrganizeImports => {
            imports_actions::resolve
        }
        ActionId::FillArms => fill_arms::resolve,
        ActionId::Stub { .. } => stubs::resolve,
        ActionId::GenerateFn { .. } => generate::resolve,
        ActionId::MakeVisible { .. } => stubs::resolve_make_visible,
        ActionId::Habit { .. } => habits::resolve,
        ActionId::Rename { .. } => generic::resolve_rename,
        ActionId::Declare { .. } => generic::resolve_declare,
        // The frame resolves a refactor through `refactor::resolve_checked`
        // and `verify` (G2 plan §1.5); this arm keeps the match exhaustive
        // and serves tests that set `TEST_RESOLVERS`.
        ActionId::Refactor { .. } => refactor::resolve,
        // Through `json_code::resolve_checked` and `verify`, as a refactor.
        ActionId::GenerateJson { .. } => json_code::resolve,
    }
}
