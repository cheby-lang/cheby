//! The link of a JS build: from the records of a program to its files
//! (js-backend.md §1, §2, §5).
//!
//! 1. [`graph`] finds the items that the entries reach, and whether one of
//!    them makes a handle. Without one the code without counts is used.
//! 2. [`analysis`] decides which functions wait and which variants are needed.
//! 3. [`tails`] decides which tail calls bounce, and which functions recur.
//! 4. [`render`] writes the code of what is needed.
//! 5. [`files`] makes files or one flat text of it.
//!
//! The driver calls [`link`], then [`Linked::load`], which reads the
//! hand-written files that the code uses, and then [`Linked::directory`], or
//! [`Linked::flat`] for `crate::bundle`.
//!
//! The output depends on the records, their order and the entries alone.

use std::collections::{BTreeMap, BTreeSet};

use cheby_iface::Ice;
use oxc_sourcemap::OwnedSourceMap;

use crate::bundle::Import;
use crate::foreign::{self, Files, Target};
use crate::print::quoted;
use crate::record::Record;

mod analysis;
mod files;
mod graph;
mod render;
mod tails;
#[cfg(test)]
mod tests;

pub use files::module_dir;
use files::{Layout, RUNTIME, Tail};
use render::{Def, Rendered, Use};

/// The file that starts the program (D-2254).
pub const MAIN: &str = "main.mjs";
/// The file that exports `run` (D-2254).
pub const PROGRAM: &str = "program.mjs";
/// The file that exports `tests`.
pub const TESTS: &str = "tests.mjs";

/// What a build starts.
#[derive(Clone, Debug)]
pub enum Entry<'a> {
    /// A program: the item [`crate::emit::entry_name`] of its `main`, and the
    /// name of the program.
    Main { item: &'a str, program: &'a str },
    /// Tests, each with its id, for the test runner: [`TESTS`] exports
    /// `tests`, an array of pairs of an id and a function value.
    Tests(&'a [(String, String)]),
    /// Constants to evaluate through the JS back end, in order, each with
    /// its path, the item [`crate::emit::initializer_name`] of its
    /// initializer, its hash seed and the time limit of its top-level
    /// evaluation in milliseconds (D-2448, D-538, D-2458): [`PROGRAM`] exports
    /// `run`, which evaluates them and gives their values as JSON
    /// (`runtime-js/consteval.mjs`).
    Constants(&'a [(String, String, u64, u64)]),
    /// Tests for a host that has no test process of its own, such as a
    /// browser page, each with its id, its item and the JSON of its session
    /// (D-2457): [`PROGRAM`] exports `run`, which runs them one at a time
    /// through `runtime-js/testpage.mjs`.
    PageTests(&'a [(String, String, String)]),
}

/// The source maps of a directory build (D-2259).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Maps {
    #[default]
    None,
    /// Each file names its map, which is beside it.
    Linked,
    /// No file names its map.
    Apart,
}

/// Gives the text of a source by the name in [`Record::source`].
pub type Sources<'s> = &'s dyn Fn(&str) -> Option<&'s str>;

/// A file of the output.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutFile {
    /// From the output's root, with `/`.
    pub path: String,
    pub text: String,
    /// The text of the source map.
    pub map: Option<String>,
}

/// A name that the program takes from a file that an `@external(js, …)` of
/// `module` names.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ForeignUse {
    pub module: String,
    /// The specifier as it is written.
    pub file: String,
    pub name: String,
}

/// What the files of the program's `@external`s are in the output.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Targets(BTreeMap<String, BTreeMap<String, Target>>);

impl Targets {
    fn get(&self, module: &str, file: &str) -> Option<&Target> {
        self.0.get(module)?.get(file)
    }
}

/// The code of a program, before it is put into files.
#[derive(Debug)]
pub struct Linked<'a> {
    program: graph::Program<'a>,
    tails: tails::Tails,
    rendered: Rendered<'a>,
    tail: Tail,
    main: &'static str,
    marks: bool,
}

/// A program as one flat text, for `crate::bundle::Program`.
#[derive(Debug)]
pub struct Flat {
    pub text: String,
    pub map: Option<OwnedSourceMap>,
    pub imports: Vec<Import>,
    /// The name of the function that is `run`.
    pub run: &'static str,
}

/// Links the program of `records` that starts at `entry`. With `maps` the
/// code keeps its places in the sources.
///
/// # Errors
///
/// An [`Ice`] if the records do not fit together, such as a name that none
/// defines.
pub fn link<'a>(records: &[&'a Record], entry: &Entry<'_>, maps: bool) -> Result<Linked<'a>, Ice> {
    let mut program = graph::Program::new(records);
    let names: Vec<&str> = match entry {
        Entry::Main { item, .. } => vec![item],
        Entry::Tests(tests) => tests.iter().map(|(_, item)| item.as_str()).collect(),
        Entry::Constants(constants) => constants
            .iter()
            .map(|(_, item, _, _)| item.as_str())
            .collect(),
        Entry::PageTests(tests) => tests.iter().map(|(_, item, _)| item.as_str()).collect(),
    };
    let mut roots = Vec::with_capacity(names.len());
    for name in names {
        roots.push(program.find(name)?);
    }
    let mut reached = program.reach(&roots)?;
    let mut counts = false;
    for &id in &reached {
        counts |= program.entry(id)?.item.makes_handles;
    }
    if counts {
        program.count();
        reached = program.reach(&roots)?;
    }
    let analysis = analysis::Analysis::new(&program, &reached, &roots)?;
    let tails = tails::Tails::new(&program, &analysis, &reached)?;
    let (rendered, values) = render::render(&program, &analysis, &tails, &roots, maps)?;
    let mut defs = Vec::with_capacity(values.len());
    let mut called = Vec::with_capacity(values.len());
    for (def, name) in values {
        defs.push(def);
        called.push(name);
    }
    let (tail, main) = ending(entry, defs, &called);
    Ok(Linked {
        program,
        tails,
        rendered,
        tail,
        main,
        marks: maps,
    })
}

/// What the file with the entries ends with, and its place. `names` are the
/// function values of the entries.
fn ending(entry: &Entry<'_>, defs: Vec<Def>, names: &[String]) -> (Tail, &'static str) {
    match entry {
        Entry::Main { program, .. } => {
            let main = names.first().map_or("", |name| name);
            let text = format!(
                "const run = (options) => $start({main}, options, {});\n",
                quoted(program)
            );
            let start = Use::Runtime {
                file: "program.mjs",
                name: "start".to_owned(),
                local: "$start".to_owned(),
            };
            let tail = Tail {
                text,
                uses: vec![start],
                defs,
            };
            (tail, PROGRAM)
        }
        Entry::Tests(tests) => {
            let rows: Vec<String> = tests
                .iter()
                .zip(names)
                .map(|((id, _), name)| format!("  [{}, {name}],\n", quoted(id)))
                .collect();
            let rows = rows.concat();
            let tail = Tail {
                text: format!("const tests = [\n{rows}];\n"),
                uses: Vec::new(),
                defs,
            };
            (tail, TESTS)
        }
        Entry::Constants(constants) => {
            let rows: Vec<String> = constants
                .iter()
                .zip(names)
                .map(|((path, _, seed, limit), name)| {
                    format!("  [{}, {name}, {seed}n, {limit}],\n", quoted(path))
                })
                .collect();
            let evaluate = Use::Runtime {
                file: "consteval.mjs",
                name: "$evaluate".to_owned(),
                local: "$evaluate".to_owned(),
            };
            let tail = Tail {
                text: format!("const run = () => $evaluate([\n{}]);\n", rows.concat()),
                uses: vec![evaluate],
                defs,
            };
            (tail, PROGRAM)
        }
        Entry::PageTests(tests) => {
            let rows: Vec<String> = tests
                .iter()
                .zip(names)
                .map(|((id, _, session), name)| format!("  [{}, {name}, {session}],\n", quoted(id)))
                .collect();
            let run_tests = Use::Runtime {
                file: "testpage.mjs",
                name: "$runTests".to_owned(),
                local: "$runTests".to_owned(),
            };
            let tail = Tail {
                text: format!(
                    "const run = (options) => $runTests([\n{}], options);\n",
                    rows.concat()
                ),
                uses: vec![run_tests],
                defs,
            };
            (tail, PROGRAM)
        }
    }
}

impl Linked<'_> {
    /// What the program takes from files that an `@external(js, …)` names.
    #[must_use]
    pub fn foreign(&self) -> BTreeSet<ForeignUse> {
        self.uses()
            .filter_map(|used| match used {
                Use::Foreign {
                    module, file, name, ..
                } => Some(ForeignUse {
                    module: (*module).to_owned(),
                    file: (*file).to_owned(),
                    name: name.clone(),
                }),
                Use::Def(_) | Use::Runtime { .. } => None,
            })
            .collect()
    }

    /// The places of the runtime's files that the program uses itself.
    #[must_use]
    pub fn runtime(&self) -> BTreeSet<String> {
        // The table of positions is in this one.
        let own = ["report.mjs", "program.mjs"];
        self.uses()
            .filter_map(|used| match used {
                Use::Runtime { file, .. } => Some(*file),
                Use::Def(_) | Use::Foreign { .. } => None,
            })
            .chain(own)
            .map(|file| format!("{RUNTIME}/{file}"))
            .collect()
    }

    fn uses(&self) -> impl Iterator<Item = &Use<'_>> {
        // The ending's own, such as `consteval.mjs` of an evaluation of
        // constants, which no code of the program may use.
        let ending = &self.tail.uses;
        self.rendered
            .codes
            .iter()
            .flat_map(|code| &code.uses)
            .chain(ending)
    }

    /// Adds the hand-written files that the program uses to `files`.
    ///
    /// # Errors
    ///
    /// Every `@external` whose file is missing or wrong, and `None` for an
    /// error in the runtime itself.
    pub fn load(
        &self,
        files: &mut Files<'_>,
    ) -> Result<Targets, Vec<(Option<ForeignUse>, foreign::Error)>> {
        let mut errors = Vec::new();
        for place in self.runtime() {
            if let Err(error) = files.add_embedded(&place) {
                errors.push((None, error));
            }
        }
        let mut targets = Targets::default();
        for used in self.foreign() {
            match files.external(&module_dir(&used.module), &used.file, &used.name) {
                Ok(target) => {
                    targets
                        .0
                        .entry(used.module)
                        .or_default()
                        .insert(used.file, target);
                }
                Err(error) => errors.push((Some(used), error)),
            }
        }
        if errors.is_empty() {
            Ok(targets)
        } else {
            Err(errors)
        }
    }

    /// The generated files of a directory build, [`MAIN`] and [`PROGRAM`], or
    /// [`TESTS`], among them. The hand-written files are not.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `targets` is not of this program.
    pub fn directory(
        &self,
        targets: &Targets,
        maps: Maps,
        sources: Sources<'_>,
    ) -> Result<Vec<OutFile>, Ice> {
        let maps = if self.marks { maps } else { Maps::None };
        let mut out = self.layout()?.directory(targets, maps, sources)?;
        if self.main == PROGRAM {
            out.push(OutFile {
                path: MAIN.to_owned(),
                text: format!(
                    "import {{ run }} from \"./{PROGRAM}\";\n\
                     import {{ finish }} from \"./{RUNTIME}/program.mjs\";\n\n\
                     run().then(finish);\n"
                ),
                map: None,
            });
        }
        Ok(out)
    }

    /// The generated code as one text without imports and exports.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if `targets` is not of this program.
    pub fn flat(&self, targets: &Targets, sources: Sources<'_>) -> Result<Flat, Ice> {
        let (text, map, imports) = self.layout()?.flat(targets, self.marks, sources)?;
        Ok(Flat {
            text,
            map,
            imports,
            run: if self.main == PROGRAM { "run" } else { "tests" },
        })
    }

    fn layout(&self) -> Result<Layout<'_, '_>, Ice> {
        Layout::new(
            &self.program,
            &self.rendered,
            &self.tails,
            self.main,
            &self.tail,
        )
    }
}
