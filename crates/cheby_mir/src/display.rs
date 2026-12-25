//! Display names of functions (D-1041), which a backtrace shows: one
//! function for code generation's module records and for the release
//! inliner's scopes (D-2607), so an inlined call's frame is named as the
//! function's own frame is.

use cheby_iface::{DefId, Ice};

use crate::ir::{DefName, FnKey};

/// The display name of the function `key` (D-1041), with `copied_from`
/// as [`crate::Function::copied_from`] holds it, of a tests unit when
/// `tests`, its defs named by `name_of`; `None`
/// for code without one: value shims, `dyn` forwarders, trampolines and
/// entry thunks (a `@blocking` shim has no key). D-1234:
///
/// - a top-level function or a constant's initializer: its module path and
///   name joined by `::`, as source code names it (`demo::check`,
///   `std::list::fold`); a std function a user unit instantiates keeps its
///   std path, and a definition made in the REPL is its item path in its
///   entry's module (`<repl:2>::f`), as MIR names it;
/// - a test: as `cheby test` prints it, `demo "adds"`; a REPL entry's body,
///   the `test` item of its entry's module, is `<repl:N>`;
/// - a closure: its owner's name and `::{fn#<n>}`, `n` from 0 as in D-456's
///   symbol (`demo::double_all::{fn#0}`, `demo "adds"::{fn#0}`); a closure
///   the release inliner copied from another unit's body, `copied_from`
///   ([`crate::Function::copied_from`]), by the owner and index it had
///   there (D-2019, refines D-1234), so `std::gen::in_span::{fn#0}` keeps its name
///   in the user's unit;
/// - a continuation (D-780): its owner's name;
/// - a clone (design T12): the name of the function it was made from;
/// - a built-in tuple function (D-560, D-583): `<builtin>`.
///
/// Every module path is the one source code names ([`source_module`]), so
/// a function keeps its name after a REPL `:reload` or a re-check.
///
/// # Errors
///
/// An internal error if `name_of` has no name for a def the key or
/// `copied_from` names.
pub fn display_name(
    key: FnKey,
    copied_from: Option<(DefId, u32)>,
    tests: bool,
    name_of: impl Fn(DefId) -> Result<DefName, Ice>,
) -> Result<Option<String>, Ice> {
    let owner = |def| -> Result<String, Ice> {
        let name = name_of(def)?;
        Ok(if tests {
            test_name(&name)
        } else {
            source_path(&name)
        })
    };
    Ok(match key {
        FnKey::Item(def) | FnKey::ConstInit(def) => Some(source_path(&name_of(def)?)),
        FnKey::Test(def) => Some(test_name(&name_of(def)?)),
        // A copy is named as the function it was written in names it,
        // which is never a test: only a module's functions travel.
        FnKey::Closure { .. } if let Some((def, index)) = copied_from => {
            Some(format!("{}::{{fn#{index}}}", source_path(&name_of(def)?)))
        }
        // The clone of a call modulo cons is named as the function it
        // continues (D-2248).
        FnKey::Closure { owner: def, index }
        | FnKey::ModCons {
            owner: def,
            closure: Some(index),
        } => Some(format!("{}::{{fn#{index}}}", owner(def)?)),
        FnKey::Continuation { owner: def, .. }
        | FnKey::ModCons {
            owner: def,
            closure: None,
        } => Some(owner(def)?),
        // A clone is named as the function it was made from (design T12).
        FnKey::Specialized { origin, .. } => Some(source_path(&name_of(origin)?)),
        FnKey::TupleDictFn { .. } => Some(BUILTIN_NAME.to_owned()),
        FnKey::ValueShim(_)
        | FnKey::DynForward { .. }
        | FnKey::IfaceEntry { .. }
        | FnKey::Entry(_)
        | FnKey::Trampoline(_) => None,
    })
}

/// The name of built-in code without a source (D-583).
const BUILTIN_NAME: &str = "<builtin>";

/// The module path of every REPL entry starts with this (`<repl:N>`).
const REPL_MODULE_PREFIX: &str = "<repl:";

/// A test's display name, `module "name"`, as `cheby test` prints it; a
/// REPL entry's body, its entry's module path `<repl:N>`.
fn test_name(name: &DefName) -> String {
    let module = source_module(&name.module);
    if module.starts_with(REPL_MODULE_PREFIX) {
        module
    } else {
        format!("{module} \"{}\"", name.item)
    }
}

/// `name`'s item path, `module::item`, with the module path that source
/// code names ([`source_module`]); the item alone for a builtin def.
fn source_path(name: &DefName) -> String {
    if name.module.is_empty() {
        name.item.to_string()
    } else {
        format!("{}::{}", source_module(&name.module), name.item)
    }
}

/// `module` as source code names it (D-1041): a REPL `:reload` loads each
/// reloaded module under a path whose last segment carries a generation
/// mark, `fib<r1>`, and a REPL entry checked again is lowered as the
/// module `<repl:N:G>`; a backtrace names them `fib` and `<repl:N>`, as
/// before the reload. D-1234.
fn source_module(module: &str) -> String {
    if let Some(inner) = module
        .strip_prefix(REPL_MODULE_PREFIX)
        .and_then(|rest| rest.strip_suffix('>'))
    {
        let number = inner.split(':').next().unwrap_or(inner);
        return format!("{REPL_MODULE_PREFIX}{number}>");
    }
    module
        .split("::")
        .map(without_reload_mark)
        .collect::<Vec<_>>()
        .join("::")
}

/// A module path's `segment` without the generation mark `<r<n>>` that a
/// REPL `:reload` gives it; no identifier contains `<`.
fn without_reload_mark(segment: &str) -> &str {
    segment
        .strip_suffix('>')
        .and_then(|rest| rest.rsplit_once("<r"))
        .filter(|(_, digits)| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .map_or(segment, |(name, _)| name)
}
