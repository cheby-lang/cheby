//! Code lenses (X §7.2, D-2149): facts shown above a declaration, each
//! with the hover twin that says the same (D-1421).
//!
//! Each provider of [`PROVIDERS`] gives the lenses of one kind, from a
//! [`LensCx`]; [`lenses`] gathers them in range order. The `interfaces`
//! provider gives a type the interfaces it satisfies, in every document,
//! owned or not (G2-Q6, D-2154; G2-Q7, D-2155). The `near_misses`
//! provider gives it a second lens, only when it nearly satisfies an
//! interface the document's module can name (G2-Q2, D-2150; G2-Q3,
//! D-2151). Both run only with `lenses.interfaces` (D-1376). The
//! `provides` provider gives a function what it makes satisfy what, only
//! with `lenses.provides`. The `run_lenses` provider gives a test and
//! `main` a lens whose command the client runs (D-1397, D-2167). The
//! `memory` provider counts a function's memory facts, as
//! `ownership.lens` says (D-1420, D-1421). Lenses have no resolve: each is whole when listed (D-2149).
//!
//! The first three read [`satisfaction`], memoized per type, and keep only the interfaces that [`nameable`] lets the document's module name
//! (G2-Q4, D-2152). Names are written as that module writes them
//! (D-1384), with no backticks, and lists are sorted by that text in
//! byte order (D-2154, D-2171). Near misses come only for types of the
//! session's own modules, a rule [`satisfaction`] keeps (D-2151,
//! D-2170), so no provider reads
//! `ModuleView::is_own`. A module whose view lends no tree or resolution
//! gets no lens, as it gets no hover. The server reads no such view for an
//! open document: a path dependency's file, once opened, is a document of
//! its own package, the one of the nearest `cheby.toml`, whose view has
//! both.

use std::path::{Path, PathBuf};

use cheby_driver::analysis::{
    DefId, DefKind, FileLocation, ItemSig, ModuleView, ParamIdx, Reason, Snapshot, TextRange,
};

use crate::features::Analyzed;
use crate::features::ide::memory;
use crate::features::ide::print::Printer;
use crate::features::ide::run_lenses;
use crate::features::ide::satisfaction::{Near, NearKind, nameable, provided_by, satisfaction};
use crate::server::{MemoryFacts, OwnershipLens};

/// How many interfaces an interface lens names before "and N more"
/// (D-2154).
const MAX_INTERFACES: usize = 4;

/// How many near misses a near-miss lens names before "and N more"
/// (D-2154).
const MAX_NEAR: usize = 2;

/// One lens: a title over a range, with the command a click runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lens {
    /// The name token of its type or function.
    pub range: TextRange,
    /// What it shows.
    pub title: String,
    /// What a click on it runs.
    pub command: LensCommand,
}

/// What a click on a lens runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LensCommand {
    /// `cheby.noop`: a lens that only shows a fact.
    Noop,
    /// `cheby.showOwnership`: opens the memory facts of the function `item`
    /// of the file at `path` (D-1378).
    ShowOwnership {
        /// The document's absolute path.
        path: PathBuf,
        /// The function's name.
        item: String,
    },
    /// A command the client runs (D-1378): `cheby.runTest` or
    /// `cheby.runMain`, with the command line `argv` to run in the folder
    /// `cwd` (D-1397, D-2167).
    Client {
        /// The command's name, as `clientCommands` lists it.
        command: &'static str,
        /// The command line, its file arguments plain paths in the
        /// platform's form (D-2167).
        argv: Vec<String>,
        /// The folder it runs in, a plain path in the platform's form.
        cwd: PathBuf,
    },
}

/// What a lens provider reads. Settings come as values, never as
/// `Settings` or `ClientCaps` (as `FixCx` does).
#[derive(Debug)]
pub(crate) struct LensCx<'a> {
    /// The snapshot and its memos.
    pub analyzed: &'a Analyzed,
    /// The document's module.
    pub view: ModuleView<'a>,
    /// `lenses.interfaces`: the interface and near-miss lenses.
    pub interfaces: bool,
    /// `lenses.provides`: the provides lens.
    pub provides: bool,
    /// `clientCommands`: the commands the client runs, which decide the
    /// run lenses (D-1378, D-2167).
    pub client_commands: &'a [String],
    /// The session's package root, `None` in a single-file session
    /// (D-1949), whose run lenses run in the file's folder (D-2167).
    pub root: Option<&'a Path>,
    /// The memory facts of the document's package, and `ownership.lens`.
    pub memory: Option<(&'a MemoryFacts, OwnershipLens)>,
}

/// A provider: the lenses of one kind in a document.
pub(crate) type LensProvide = fn(&LensCx<'_>) -> Vec<Lens>;

/// Each provider, by name, in order. A wave adds one line.
pub(crate) const PROVIDERS: &[(&str, LensProvide)] = &[
    ("interfaces", interfaces),
    ("near_misses", near_misses),
    ("provides", provides),
    ("run_lenses", run_lenses::provide),
    ("memory", memory_lenses),
];

/// Every provider's lenses, sorted by range start, then by provider order.
pub(crate) fn lenses(cx: &LensCx<'_>) -> Vec<Lens> {
    let mut all: Vec<Lens> = PROVIDERS
        .iter()
        .flat_map(|(_, provide)| provide(cx))
        .collect();
    // A stable sort keeps the provider order among lenses of one start.
    all.sort_by_key(|lens| lens.range.start());
    all
}

/// The interface lens of each type that satisfies an interface its module
/// can name (G2-Q6, D-2154): `satisfies Show, ops::Compare`, a condition
/// as `Show when T: Show`, at most four names, then "and N more".
fn interfaces(cx: &LensCx<'_>) -> Vec<Lens> {
    if !cx.interfaces {
        return Vec::new();
    }
    let snapshot = &*cx.analyzed.snapshot;
    let names = Names::new(snapshot, cx.view);
    declared(cx.view, DefKind::Type)
        .into_iter()
        .filter_map(|(ty, range)| {
            let found = satisfaction(cx.analyzed, cx.view, ty);
            let mut shown: Vec<String> = found
                .satisfied
                .iter()
                .filter(|s| nameable(snapshot, cx.view, s.iface))
                .map(|s| names.conditional(s.iface, ty, &s.when))
                .collect();
            if shown.is_empty() {
                return None;
            }
            shown.sort();
            Some(fact(
                range,
                format!("satisfies {}", capped(shown, MAX_INTERFACES)),
            ))
        })
        .collect()
}

/// The near-miss lens of each type that nearly satisfies an interface its
/// module can name (G2-Q2, D-2150; G2-Q3, D-2151): `almost Shape (missing
/// perimeter)` for an interface `Shape` of `area` and `perimeter`,
/// sorted by name, at most two, then "and N more" (D-2154, D-2171).
fn near_misses(cx: &LensCx<'_>) -> Vec<Lens> {
    if !cx.interfaces {
        return Vec::new();
    }
    let snapshot = &*cx.analyzed.snapshot;
    let names = Names::new(snapshot, cx.view);
    declared(cx.view, DefKind::Type)
        .into_iter()
        .filter_map(|(ty, range)| {
            let found = satisfaction(cx.analyzed, cx.view, ty);
            let mut shown: Vec<(String, String)> = found
                .near
                .iter()
                .filter(|near| nameable(snapshot, cx.view, near.iface))
                .map(|near| (names.printer.def_name(near.iface), short_reason(cx, near)))
                .collect();
            if shown.is_empty() {
                return None;
            }
            shown.sort();
            let shown: Vec<String> = shown
                .into_iter()
                .map(|(name, reason)| format!("{name} ({reason})"))
                .collect();
            Some(fact(range, format!("almost {}", capped(shown, MAX_NEAR))))
        })
        .collect()
}

/// The provides lens of each top-level function that makes a type satisfy
/// an interface (G2-Q5, D-2153): `makes Point satisfy Show`, the
/// interfaces of one type sorted and joined by ", ", a condition as `Show
/// when T: Show`, and the types, in `provided_by`'s order, joined by ", "
/// (D-2154).
fn provides(cx: &LensCx<'_>) -> Vec<Lens> {
    if !cx.provides {
        return Vec::new();
    }
    let snapshot = &*cx.analyzed.snapshot;
    let names = Names::new(snapshot, cx.view);
    declared(cx.view, DefKind::Fn)
        .into_iter()
        .filter_map(|(func, range)| {
            let mut by_type: Vec<(DefId, Vec<String>)> = Vec::new();
            for provided in provided_by(cx.analyzed, cx.view, func) {
                if !nameable(snapshot, cx.view, provided.iface) {
                    continue;
                }
                let shown = names.conditional(provided.iface, provided.ty, &provided.when);
                match by_type.iter_mut().find(|(ty, _)| *ty == provided.ty) {
                    Some((_, ifaces)) => ifaces.push(shown),
                    None => by_type.push((provided.ty, vec![shown])),
                }
            }
            if by_type.is_empty() {
                return None;
            }
            let title: Vec<String> = by_type
                .into_iter()
                .map(|(ty, mut ifaces)| {
                    ifaces.sort();
                    format!(
                        "makes {} satisfy {}",
                        names.printer.def_name(ty),
                        ifaces.join(", ")
                    )
                })
                .collect();
            Some(fact(range, title.join(", ")))
        })
        .collect()
}

/// The memory lens of each function `ownership.lens` picks: `memory: 1
/// copy, 2 in place` (D-1420). Its click opens every fact, which hover
/// says too (D-1421).
fn memory_lenses(cx: &LensCx<'_>) -> Vec<Lens> {
    let snapshot = &*cx.analyzed.snapshot;
    let Some((facts, which)) = cx.memory else {
        return Vec::new();
    };
    let Some(FileLocation::Package(path)) = cx.view.file().and_then(|file| snapshot.location(file))
    else {
        return Vec::new();
    };
    let Some(marks) = memory::marks(snapshot, cx.view, facts) else {
        return Vec::new();
    };
    memory::lenses(&marks, which)
        .into_iter()
        .map(|(range, title, item)| Lens {
            range,
            title,
            command: LensCommand::ShowOwnership {
                path: path.clone(),
                item,
            },
        })
        .collect()
}

/// The parenthesis of a near-miss lens (D-2154): hover's reason, shortened,
/// read from `Near.kind` and `Near.err` with names as `cx.view` writes them.
fn short_reason(cx: &LensCx<'_>, near: &Near) -> String {
    let snapshot = &*cx.analyzed.snapshot;
    let found = found_fn(&near.err.reason);
    let found_name = || found.map_or_else(|| "a function".to_owned(), |f| item_name(snapshot, f));
    match near.kind {
        NearKind::Missing { missing } => format!("missing {}", item_name(snapshot, missing)),
        NearKind::LessVisible => format!("{} is less visible", found_name()),
        NearKind::Signature => format!("{} has another signature", found_name()),
        NearKind::Undetermined => {
            let param = match &near.err.reason {
                Reason::Undetermined { found, param, .. } => {
                    fn_param_name(snapshot, *found, *param)
                }
                Reason::Missing { .. }
                | Reason::LessVisible { .. }
                | Reason::KeyFunction { .. }
                | Reason::CallSiteFunction { .. }
                | Reason::GatedFunction { .. }
                | Reason::Signature { .. }
                | Reason::HomeNotInDeps { .. }
                | Reason::NoModule
                | Reason::Param { .. }
                | Reason::Dyn { .. }
                | Reason::Element { .. }
                | Reason::Bound { .. }
                | Reason::Descriptor { .. }
                | Reason::TooDeep => None,
            };
            let param = param.unwrap_or_else(|| "a type parameter".to_owned());
            format!("nothing determines {param} of {}", found_name())
        }
    }
}

/// The function a reason names as found, if it names one.
fn found_fn(reason: &Reason) -> Option<DefId> {
    match reason {
        Reason::LessVisible { found, .. }
        | Reason::KeyFunction { found, .. }
        | Reason::CallSiteFunction { found, .. }
        | Reason::GatedFunction { found, .. }
        | Reason::Signature { found, .. }
        | Reason::Undetermined { found, .. }
        | Reason::Bound { found, .. } => Some(*found),
        Reason::Missing { .. }
        | Reason::HomeNotInDeps { .. }
        | Reason::NoModule
        | Reason::Param { .. }
        | Reason::Dyn { .. }
        | Reason::Element { .. }
        | Reason::Descriptor { .. }
        | Reason::TooDeep => None,
    }
}

/// A lens that only shows a fact.
const fn fact(range: TextRange, title: String) -> Lens {
    Lens {
        range,
        title,
        command: LensCommand::Noop,
    }
}

/// `shown` joined by ", ", the first `max` of them, then "and N more".
fn capped(shown: Vec<String>, max: usize) -> String {
    let more = shown.len().saturating_sub(max);
    let joined = shown
        .into_iter()
        .take(max)
        .collect::<Vec<String>>()
        .join(", ");
    if more == 0 {
        joined
    } else {
        format!("{joined} and {more} more")
    }
}

/// The items of `kind` that `view` declares, in item order, each with the
/// range of its name: what the lenses sit on. Empty for a module with no
/// tree or resolution. A hidden item, and one a REPL entry replaced, has
/// no lens.
fn declared(view: ModuleView<'_>, kind: DefKind) -> Vec<(DefId, TextRange)> {
    let (Some(_), Some(resolved), Some(iface)) = (view.tree(), view.resolved(), view.interface())
    else {
        return Vec::new();
    };
    resolved
        .items
        .iter_enumerated()
        .filter(|&(index, item)| {
            item.kind == kind && !iface.is_hidden(index) && iface.is_current(index)
        })
        .map(|(index, item)| (resolved.def_id(index), item.name_span.range))
        .collect()
}

/// The name of the item `def`, bare.
fn item_name(snapshot: &Snapshot, def: DefId) -> String {
    snapshot
        .interfaces()
        .get(def.module)
        .and_then(|iface| iface.item(def.index))
        .map_or_else(
            || "?".to_owned(),
            |item| snapshot.globals().names.get(item.name).to_owned(),
        )
}

/// The name of the type parameter `param` of the function `func`.
fn fn_param_name(snapshot: &Snapshot, func: DefId, param: ParamIdx) -> Option<String> {
    let item = snapshot.interfaces().get(func.module)?.item(func.index)?;
    let ItemSig::Fn(sig) = &item.sig else {
        return None;
    };
    let param = sig.generics.params.get(param)?;
    Some(snapshot.globals().names.get(param.name).to_owned())
}

/// Names as one module writes them (D-1384), for lens titles: a type or
/// interface alone through [`Printer::def_name`], as hover writes it.
struct Names<'s> {
    snapshot: &'s Snapshot,
    printer: Printer<'s>,
}

impl<'s> Names<'s> {
    fn new(snapshot: &'s Snapshot, view: ModuleView<'s>) -> Self {
        Self {
            snapshot,
            printer: Printer::new(snapshot, view),
        }
    }

    /// The interface `iface` that the type `ty` satisfies under `when`:
    /// `Show`, or `Show when K: Compare + Show and V: Show`.
    fn conditional(&self, iface: DefId, ty: DefId, when: &[(ParamIdx, DefId)]) -> String {
        let name = self.printer.def_name(iface);
        if when.is_empty() {
            return name;
        }
        let item = self
            .snapshot
            .interfaces()
            .get(ty.module)
            .and_then(|i| i.item(ty.index));
        let generics = match item.map(|item| &item.sig) {
            Some(ItemSig::Type(def)) => Some(&def.generics),
            Some(
                ItemSig::Fn(_)
                | ItemSig::Ctor(_)
                | ItemSig::Alias(_)
                | ItemSig::Const(_)
                | ItemSig::Interface(_)
                | ItemSig::InterfaceFn(_)
                | ItemSig::Test
                | ItemSig::Error,
            )
            | None => None,
        };
        let names = &self.snapshot.globals().names;
        // Each parameter once, its interfaces joined by " + " as a bound
        // is written, sorted by name; the parameters in their order.
        let mut by_param: Vec<(ParamIdx, Vec<String>)> = Vec::new();
        for &(param, bound) in when {
            let shown = self.printer.def_name(bound);
            match by_param.iter_mut().find(|(p, _)| *p == param) {
                Some((_, bounds)) => bounds.push(shown),
                None => by_param.push((param, vec![shown])),
            }
        }
        by_param.sort_by_key(|&(param, _)| param);
        let conditions: Vec<String> = by_param
            .into_iter()
            .map(|(param, mut bounds)| {
                bounds.sort();
                let param = generics
                    .and_then(|g| g.params.get(param))
                    .map_or("?", |p| names.get(p.name));
                format!("{param}: {}", bounds.join(" + "))
            })
            .collect();
        format!("{name} when {}", conditions.join(" and "))
    }
}

#[cfg(test)]
#[path = "lenses_tests.rs"]
mod tests;
