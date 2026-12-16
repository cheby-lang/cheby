//! The MIR units of a JS build, lowered for `js`, counted and checked.
//!
//! A unit holds a module's functions that exist on `js`. A constant's
//! initializer is in none: constants are evaluated on the host and printed
//! (D-2284, [`super::consts`]).

use cheby_diag::SourceMap;
use cheby_iface::{DepView, Ice, ModuleId};
use cheby_mir::{Defs, LowerCx, MirModule, MirOptions, Target};
use cheby_types::thir;
use rayon::prelude::*;

use crate::backend::{checked, view_of};
use crate::frontend::Frontend;

/// Which part of a module a unit holds.
pub(crate) enum Part<'a> {
    /// Its functions and types.
    Code,
    /// These `test` blocks of it.
    #[expect(dead_code, reason = "`cheby test --target js` starts here")]
    Tests(&'a [&'a thir::TestDef]),
}

/// The unit of `part` of `module`, counted with `mir`.
///
/// # Errors
///
/// An [`Ice`] if the module was not checked or does not lower.
pub(crate) fn lower(
    front: &Frontend,
    sources: &SourceMap,
    module: ModuleId,
    part: &Part<'_>,
    mir: &MirOptions,
) -> Result<MirModule, Ice> {
    let mut unit = lower_uncounted(front, sources, module, part)?;
    cheby_mir::count_lowered_with(&mut unit, &mir.for_js())?;
    Ok(unit)
}

/// The code of `modules` without reference counts, as a release build
/// optimizes it.
///
/// # Errors
///
/// As [`lower`].
pub(crate) fn lower_all(
    front: &Frontend,
    sources: &SourceMap,
    modules: &[ModuleId],
) -> Result<Vec<MirModule>, Ice> {
    modules
        .par_iter()
        .map(|&module| lower_uncounted(front, sources, module, &Part::Code))
        .collect()
}

/// [`lower`] without reference counts.
fn lower_uncounted(
    front: &Frontend,
    sources: &SourceMap,
    module: ModuleId,
    part: &Part<'_>,
) -> Result<MirModule, Ice> {
    let checked = checked(front, module)?;
    let own = front
        .set
        .get(module)
        .ok_or_else(|| Ice::new(format!("module {module:?} has no interface")))?;
    let deps: DepView<'_> = view_of(front, &checked.deps, None);
    let cx = LowerCx {
        defs: Defs {
            own: Some(own),
            deps: &deps,
            modules: &front.modules,
            globals: &front.globals,
        },
        sources,
        target: Target::Js,
    };
    let unit = match part {
        Part::Code => {
            let mut unit = cheby_mir::lower_items(&checked.thir, &|_| true, &cx)?;
            for external in &mut unit.externals {
                external.js_drop = checked
                    .js_drops
                    .iter()
                    .find(|(index, ..)| *index == external.def.index)
                    .map(|(_, file, name)| (file.clone(), name.clone()));
            }
            unit
        }
        Part::Tests(tests) => {
            let only = thir::Module {
                module,
                fns: Vec::new(),
                consts: Vec::new(),
                tests: tests.iter().map(|&t| t.clone()).collect(),
            };
            cheby_mir::lower_tests(&only, &cx)?
        }
    };
    cheby_mir::check_lowered(&unit)?;
    Ok(unit)
}
