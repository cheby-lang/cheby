//! The second check of a warm command (D-2369).
//!
//! A warm `cheby run`, `cheby test` or `cheby build` leaves the package
//! modules that did not change unchecked, and takes their code from records
//! ([`crate::warm_keys`]). Some of those records can be missing all the same:
//! after an edit that only a reader's lowering reads (D-955), after a body
//! edit that changes a function's borrow mask (D-812), and after a change of
//! settings (D-958). The back end finds that out while it looks the records
//! up, and then needs the bodies of those modules, and of no others, since a
//! module is lowered from its own bodies and the interfaces of the modules it
//! reads (D-246).
//!
//! [`check_missed`] gives it these bodies. It parses and checks each module
//! against the interfaces at hand, which is all that a check may read
//! (D-246). A decoded interface numbers its items as the module's source does
//! (D-2370), so the bodies name the same defs as everything the command
//! computed before. A module it cannot check, which no known case gives,
//! stays without a body, and the command starts again with every module
//! checked (D-1256).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use cheby_diag::{Diagnostic, FileId, SourceMap};
use cheby_iface::{DepView, Ice, ModuleId, ModuleTable, PackageId, ReadLog};
use cheby_package::Targets;
use cheby_package::graph::{Graph, reachable};
use cheby_resolve::{ResolveInput, StdCatalog, StdItems, collect_imports, resolve_module};
use cheby_types::{Tests, TypesInput, build_interface, check_bodies_with};
use rayon::prelude::*;

use crate::frontend::{Checked, Frontend, hidden_reads, imports_match, test_ranges};
use crate::warm_keys::WarmModule;
use crate::{Cache, Counts, std_lib};

/// The modules that a warm command did not check, and what checks them.
#[derive(Default)]
pub(crate) struct SecondCheck {
    hits: BTreeMap<ModuleId, Hit>,
    /// The command's counts of parsed and checked modules (D-1135).
    counts: Arc<Mutex<Counts>>,
}

/// A module that the command did not check.
struct Hit {
    file: FileId,
    text: Arc<str>,
    /// Its transitive dependencies, sorted.
    deps: Vec<ModuleId>,
    /// Its check, once one was asked for; `None` if that failed.
    checked: OnceLock<Option<Checked>>,
}

impl SecondCheck {
    /// The second check of a command whose front end did not check the
    /// modules of `warm`.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if one of them has no file.
    pub(crate) fn new(
        warm: &BTreeMap<ModuleId, WarmModule>,
        modules: &ModuleTable,
        sources: &SourceMap,
        graph: &Graph,
        cache: &Cache,
    ) -> Result<Self, Ice> {
        let mut hits = BTreeMap::new();
        for &module in warm.keys() {
            let info = modules.try_get(module)?;
            let (file, text) = info
                .file
                .and_then(|file| Some((file, sources.file(file)?.text_arc())))
                .ok_or_else(|| Ice::new(format!("module `{}` has no text", info.path)))?;
            hits.insert(
                module,
                Hit {
                    file,
                    text,
                    deps: reachable(graph, graph.successors(module.as_u32()))
                        .into_iter()
                        .map(ModuleId::from_u32)
                        .collect(),
                    checked: OnceLock::new(),
                },
            );
        }
        Ok(Self {
            hits,
            counts: Arc::clone(&cache.counts),
        })
    }

    /// The modules checked so far, to mark their proved checks.
    pub(crate) fn checked_mut(&mut self) -> impl Iterator<Item = (ModuleId, &mut Checked)> {
        self.hits
            .iter_mut()
            .filter_map(|(&module, hit)| Some((module, hit.checked.get_mut()?.as_mut()?)))
    }

    /// The check of `module`, if it was asked for and succeeded.
    pub(crate) fn checked(&self, module: ModuleId) -> Option<&Checked> {
        self.hits.get(&module)?.checked.get()?.as_ref()
    }
}

/// [`Frontend::check_missed`].
///
/// It is called between the parallel sections of the back end, never inside
/// one, so that a lookup of a body never waits for a check.
pub(crate) fn check_missed(
    front: &Frontend,
    modules: impl IntoIterator<Item = ModuleId>,
) -> Result<(), Ice> {
    let modules: BTreeSet<ModuleId> = modules.into_iter().collect();
    let missed: Vec<(ModuleId, &Hit)> = modules
        .into_iter()
        .filter_map(|module| Some((module, front.second.hits.get(&module)?)))
        .filter(|(_, hit)| hit.checked.get().is_none())
        .collect();
    if missed.is_empty() {
        return Ok(());
    }
    let _check = crate::phases::span(crate::phases::Phase::Check);
    let checks: Vec<Result<Option<Checked>, Ice>> = missed
        .par_iter()
        .map(|&(module, hit)| check(front, module, hit))
        .collect();
    let mut paths = Vec::with_capacity(missed.len());
    for ((module, hit), checked) in missed.into_iter().zip(checks) {
        let checked = checked?;
        if let Some(checked) = &checked {
            front.set.complete(Arc::clone(&checked.interface))?;
        }
        let _ = hit.checked.set(checked);
        let path = front.modules.try_get(module)?.path.to_string();
        if let Some(sink) = crate::borrowing::sink(front) {
            sink.parsed(&path);
        }
        paths.push(path);
    }
    crate::count(&front.second.counts, paths.clone(), paths);
    Ok(())
}

/// Parses and checks `module`, whose record said that it has no error, so
/// `None` is for a toolchain or a cache that does not keep its word.
fn check(front: &Frontend, module: ModuleId, hit: &Hit) -> Result<Option<Checked>, Ice> {
    let info = front.modules.try_get(module)?;
    // The name is the switch, so tests that run in parallel share no state.
    #[cfg(test)]
    if info.path.to_string().ends_with("::refused_by_test") {
        return Ok(None);
    }
    let (tree, syntax) = cheby_syntax::parse(hit.file, Arc::clone(&hit.text)).into_parts();
    if syntax.iter().any(Diagnostic::is_error) {
        return Ok(None);
    }
    let requests = collect_imports(&tree, &front.globals.names);
    let targets = usize::try_from(module.as_u32())
        .ok()
        .and_then(|at| front.import_targets.get(at))
        .ok_or_else(|| Ice::new(format!("module {module:?} has no imports")))?;
    if !imports_match(&requests, targets, &front.modules, &front.globals)
        || hit.deps.iter().any(|&dep| front.set.get(dep).is_none())
    {
        return Ok(None);
    }
    let log = ReadLog::new();
    let view = DepView::recording(&front.set, &hit.deps, &log);
    let known = std_lib::known();
    let (resolved, mut diagnostics) = resolve_module(&ResolveInput {
        module,
        package: info.package,
        tree: &tree,
        imports: &requests,
        targets,
        deps: view,
        modules: &front.modules,
        globals: &front.globals,
        std: StdCatalog {
            known: &known,
            items: StdItems::Shared(std_lib::item_names),
        },
        package_targets: if info.package == PackageId::STD {
            Targets::ALL
        } else {
            front.package_targets
        },
    })?;
    let types = TypesInput {
        module,
        package: info.package,
        tree: &tree,
        resolved: &resolved,
        deps: view,
        modules: &front.modules,
        real_modules: &front.modules,
        globals: &front.globals,
    };
    let (mut interface, more) = build_interface(&types)?;
    diagnostics.extend(more);
    // A dependency's tests are no part of its user's build (D-1894).
    if info.package != PackageId::LOCAL {
        let tests = test_ranges(&tree);
        diagnostics.retain(|d| {
            d.primary_span()
                .is_none_or(|span| !tests.iter().any(|t| t.contains_range(span.range)))
        });
    }
    let (thir, more) = check_bodies_with(&types, &interface, Tests::SkipOthers)?;
    diagnostics.extend(more);
    diagnostics.extend(cheby_types::finish_interface(
        &types,
        &mut interface,
        &thir,
    )?);
    if diagnostics.iter().any(Diagnostic::is_error)
        || cheby_types::dropped_body(&types, &thir, Tests::SkipOthers).is_some()
    {
        return Ok(None);
    }
    let mut checked = Checked {
        front_reads: hidden_reads(&front.modules, module, log.modules(), targets, &[]),
        deps: hit.deps.clone(),
        thir,
        drops: resolved.external_drops(),
        js_drops: resolved.external_js_drops(),
        interface: Arc::new(interface),
        warnings: Vec::new(),
        resolved: None,
        facts: None,
    };
    front.mark_checked(module, &mut checked);
    Ok(Some(checked))
}
