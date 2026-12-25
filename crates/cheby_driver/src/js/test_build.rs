//! The program of `cheby test --target js` (D-2261, D-2262): the selected
//! tests, each module's in a record of its own beside the module's (D-265),
//! and an entry for each, linked like any program. A test host loads it.

use cheby_iface::{Ice, ModuleId};
use cheby_js::link;
use cheby_js::record::Record;
use cheby_mir::{EntryKind, EntryRequest, MirModule, Target};
use cheby_types::thir;
use rayon::prelude::*;

use super::output::Tree;
use super::units::Part;
use super::{Build, Failure, JsOutput, Made, Wanted, embedded, records};
use crate::backend::TestRoot;
use crate::frontend::Frontend;
use crate::load_set::Start;
use crate::{Cache, CheckOutput, Profile};

/// The runtime's file that runs tests, whose `serve` takes the array that
/// [`link::TESTS`] exports.
const HOST: &str = "runtime-js/testhost.mjs";

/// What [`HOST`] runs on a second thread, which no import names.
pub(super) const WATCH: &str = "runtime-js/testwatch.mjs";

/// Compiles the tests `roots` of a package that is checked for `js`, and
/// gives the program's files. Its test `i` is `roots[i]`. The inner error
/// holds the diagnostics of constants that do not evaluate.
///
/// # Errors
///
/// As [`super::build_js`].
pub(crate) fn build(
    root: &std::path::Path,
    front: &Frontend,
    out: &CheckOutput,
    roots: &[TestRoot<'_>],
    profile: Profile,
    cache: Option<&Cache>,
) -> Result<Result<Tree, Vec<cheby_diag::Diagnostic>>, crate::Error> {
    let build = Build {
        root,
        front,
        out,
        mir: crate::backend::mir_options_for(profile, None)?,
        wanted: Wanted {
            library: false,
            js: JsOutput::default(),
            maps: link::Maps::None,
        },
        cache,
    };
    match build.tests(roots, None) {
        Ok(Made::Directory { files, .. }) => Ok(Ok(files)),
        Ok(Made::Nothing | Made::Bundle { .. }) => {
            Err(Ice::new("a test build gave no directory").into())
        }
        Err(Failure::Diagnostics(diagnostics)) => Ok(Err(diagnostics)),
        Err(Failure::Error(error)) => Err(error),
    }
}

/// [`build`] for a host without a test process, such as a browser page
/// (D-2457): one ES module whose `run` runs the tests through
/// `runtime-js/testpage.mjs`. `sessions` holds the JSON of each test's
/// session, as `std/property.mjs` reads it.
///
/// # Errors
///
/// As [`build`].
pub(crate) fn build_page(
    root: &std::path::Path,
    front: &Frontend,
    out: &CheckOutput,
    roots: &[TestRoot<'_>],
    sessions: &[String],
    profile: Profile,
    cache: Option<&Cache>,
) -> Result<Result<String, Vec<cheby_diag::Diagnostic>>, crate::Error> {
    let build = Build {
        root,
        front,
        out,
        mir: crate::backend::mir_options_for(profile, None)?,
        wanted: Wanted {
            library: false,
            js: JsOutput {
                bundle: true,
                ..JsOutput::default()
            },
            maps: link::Maps::None,
        },
        cache,
    };
    match build.tests(roots, Some(sessions)) {
        Ok(Made::Bundle { text, .. }) => Ok(Ok(text)),
        Ok(Made::Nothing | Made::Directory { .. }) => {
            Err(Ice::new("a page's test build gave no bundle").into())
        }
        Err(Failure::Diagnostics(diagnostics)) => Ok(Err(diagnostics)),
        Err(Failure::Error(error)) => Err(error),
    }
}

impl Build<'_> {
    /// The program of the tests `roots`: a directory for a test host, or
    /// with `sessions` a page's bundle.
    fn tests(&self, roots: &[TestRoot<'_>], sessions: Option<&[String]>) -> Result<Made, Failure> {
        let front = self.front;
        let requests: Vec<EntryRequest<'_>> = roots
            .iter()
            .map(|root| EntryRequest {
                kind: EntryKind::Test(root.test.def),
                info: Some(&root.test.entry),
            })
            .collect();
        let mut unit: MirModule =
            crate::backend::lower_entry_unit(front, &self.out.sources, &requests, Target::Js)?;
        cheby_mir::count_lowered_with(&mut unit, &self.mir.for_js())?;
        let mut loaded = front.order.clone();
        loaded.sort_unstable();
        let entries = records::emit(front, None, &loaded, &unit)?;
        let first = match self.mir.release {
            Some(levers) if levers.inline && levers.consts => {
                let starts: Vec<Start<'_>> = roots.iter().map(|r| Start::Test(r.test)).collect();
                Some(self.evaluate(&starts)?)
            }
            Some(_) | None => None,
        };
        let by_module = by_module(roots);
        let starts: Vec<ModuleId> = by_module.iter().map(|(module, _)| *module).collect();
        let mut all = self.records(&self.closure(&starts), first.as_ref())?;
        let tests: Vec<Result<Record, Ice>> = by_module
            .par_iter()
            .map(|(module, tests)| {
                let part = Part::Tests(tests);
                records::record_of(front, &self.out.sources, *module, &part, &self.mir)
            })
            .collect();
        for record in tests {
            all.push(record?);
        }
        all.push(entries);
        let mut items = Vec::with_capacity(roots.len());
        for (i, request) in requests.iter().enumerate() {
            let EntryKind::Test(def) = request.kind else {
                continue;
            };
            let module = front.modules.try_get(def.module)?.path.to_string();
            items.push((i.to_string(), cheby_js::entry_name(request.kind, &module)));
        }
        let names: Vec<&str> = items.iter().map(|(_, item)| item.as_str()).collect();
        let wanted = self.constants_named(&cheby_js::values::undefined(
            &all.iter().collect::<Vec<_>>(),
            &names,
        ))?;
        all.extend(self.constants(&wanted, first)?);
        let embedded = |place: &str| embedded::find(place).map(str::to_owned);
        let mut files = self.files(&embedded)?;
        if let Some(sessions) = sessions {
            let rows: Vec<(String, String, String)> = items
                .into_iter()
                .zip(sessions)
                .map(|((id, item), session)| (id, item, session.clone()))
                .collect();
            return self.link(&all, &link::Entry::PageTests(&rows), &mut files);
        }
        for place in [HOST, WATCH] {
            files
                .add_embedded(place)
                .map_err(|error| super::foreign_error(&error))?;
        }
        match self.link(&all, &link::Entry::Tests(&items), &mut files)? {
            Made::Directory { mut files, .. } => {
                files.insert(
                    link::MAIN.to_owned(),
                    format!(
                        "import {{ tests }} from \"./{}\";\n\
                         import {{ serve }} from \"./{HOST}\";\n\n\
                         serve(tests);\n",
                        link::TESTS
                    ),
                );
                Ok(Made::Directory {
                    files,
                    maps: Tree::new(),
                })
            }
            Made::Nothing | Made::Bundle { .. } => {
                Err(Ice::new("a test build gave no directory").into())
            }
        }
    }
}

/// The tests of each module, in the order of the modules' first tests.
fn by_module<'a>(roots: &[TestRoot<'a>]) -> Vec<(ModuleId, Vec<&'a thir::TestDef>)> {
    let mut all: Vec<(ModuleId, Vec<&thir::TestDef>)> = Vec::new();
    for root in roots {
        match all.last_mut().filter(|(module, _)| *module == root.module) {
            Some((_, tests)) => tests.push(root.test),
            None => all.push((root.module, vec![root.test])),
        }
    }
    all
}
