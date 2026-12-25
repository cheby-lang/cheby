//! Builds for `js` (M4): `cheby build` and `cheby run` with `--target js`.
//!
//! The front end checks the package for `js` (D-2261). Each module is
//! lowered and emitted into a record ([`records`]), the link decides what
//! the program reaches, the constants among it are evaluated on this machine
//! ([`consts`]), and the link writes the files. `cheby build` puts them
//! where D-2255 says ([`output`]), and `cheby run` into the cache, where a
//! host loads them ([`host`]).

pub(crate) mod consteval;
mod consts;
mod embedded;
mod host;
pub(crate) mod memo;
mod output;
mod records;
pub(crate) mod test;
pub(crate) mod test_build;
#[cfg(test)]
mod tests;
mod units;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use cheby_diag::{Diagnostic, Span};
use cheby_iface::{DefId, Ice, ModuleId};
use cheby_js::bundle;
use cheby_js::foreign::{self, Files, Package as ForeignPackage};
use cheby_js::link::{self, ForeignUse};
use cheby_js::record::{Record, Symbol};
use cheby_js::types;
use cheby_mir::fold_consts::ConstValues;
use cheby_mir::{EntryKind, EntryRequest, MirOptions, Profile, Target};
use cheby_package::{Kind, ModulePath};
use rayon::prelude::*;

pub use consteval::{JsEvaluator, evaluate_constants_with};
pub use host::Host;
pub(crate) use output::CACHE_DIR;

use crate::cache::index::CommandFamily;
use crate::frontend::{self, Frontend};
use crate::load_set::Start;
use crate::{BuildOptions, BuildOutcome, Cache, CheckOutput, Error, Origin, RunOptions};
use memo::Memo;
use output::Tree;
use units::Part;

/// A package that is checked and compiled for `js`.
enum Compiled {
    /// Diagnostics with an error, or a denied warning.
    Failed(CheckOutput),
    /// The warnings, the package's name and the output.
    Ready {
        output: CheckOutput,
        package: String,
        made: Made,
    },
}

/// What a build gives.
enum Made {
    /// A library that is built whole gives no files (D-1852).
    Nothing,
    /// The files of the output's directory, and the source maps that go
    /// elsewhere.
    Directory { files: Tree, maps: Tree },
    /// One module (D-2256).
    Bundle { text: String, map: Option<String> },
}

/// How `cheby build --target js` writes the program (D-2255 to D-2259).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JsOutput {
    /// `--bundle`: one ES module in place of a directory.
    pub bundle: bool,
    /// `--minify`: shortens a bundle.
    pub minify: bool,
    /// `--source-maps`: a release build writes source maps too, to a
    /// directory of their own.
    pub source_maps: bool,
}

/// `cheby build --target js` (D-2253, D-2255). `before_write` gets the
/// warnings once the build has passed every check.
///
/// # Errors
///
/// A tool error for a malformed or missing module path or `main`, for a
/// foreign file that is missing or wrong (D-2258), or for an output that
/// cannot be written.
pub fn build_js(
    root: &Path,
    options: &BuildOptions,
    js: JsOutput,
    cache: &Cache,
    before_write: &mut dyn FnMut(&CheckOutput),
) -> Result<BuildOutcome, Error> {
    if js.minify && !js.bundle {
        return Err(Error::new("`--minify` needs `--bundle`".to_owned()));
    }
    let maps = match options.profile {
        Profile::Debug => link::Maps::Linked,
        Profile::Release if js.source_maps => link::Maps::Apart,
        Profile::Release => link::Maps::None,
    };
    let compiled = compile(
        Origin::Package(root),
        options.module_path.as_deref(),
        options.deny_warnings,
        options.profile,
        Wanted {
            library: true,
            js,
            maps,
        },
        cache,
    )?;
    let (output, package, made) = match compiled {
        Compiled::Failed(output) => return Ok(BuildOutcome::CompileFailed(output)),
        Compiled::Ready {
            output,
            package,
            made,
        } => (output, package, made),
    };
    before_write(&output);
    let name = options
        .module_path
        .as_ref()
        .map_or_else(|| package.clone(), |path| path.replace("::", "-"));
    let place = root.join("build").join("js").join(name);
    let apart = output::with_suffix(options.output.as_deref().unwrap_or(&place), ".maps");
    let executable = match made {
        Made::Nothing if options.output.is_some() => {
            return Err(Error::new(format!(
                "package `{package}` is a library, so `cheby build` writes no output for `-o`"
            )));
        }
        Made::Nothing => return Ok(BuildOutcome::Compiled(output)),
        Made::Directory { files, maps } => {
            let dir = options.output.clone().unwrap_or(place);
            output::replace(&dir, &files, output::Holds::Build)?;
            if !maps.is_empty() {
                output::replace(&apart, &maps, output::Holds::Maps)?;
            }
            dir.join(link::MAIN)
        }
        Made::Bundle { text, map } => {
            let file = options
                .output
                .clone()
                .unwrap_or_else(|| output::with_suffix(&place, ".mjs"));
            output::bundle(&file, text, map, maps, &apart)?;
            file
        }
    };
    Ok(BuildOutcome::Linked { output, executable })
}

/// A program that is ready to run on a JS host.
#[derive(Debug)]
pub struct JsProgram {
    /// The warnings.
    pub output: CheckOutput,
    command: Command,
}

/// What [`prepare_run_js`] gives.
#[derive(Debug)]
pub enum PreparedJs {
    Ready(Box<JsProgram>),
    CompileFailed(CheckOutput),
}

/// `cheby run --target js` up to the start of the program (D-2260): the
/// files are in the cache, under the hash of what they hold, and the host is
/// found.
///
/// # Errors
///
/// As [`build_js`], and a tool error for a host that is missing or too old.
pub fn prepare_run_js(
    origin: Origin<'_>,
    options: &RunOptions,
    host: Host,
    cache: &Cache,
) -> Result<PreparedJs, Error> {
    let compiled = compile(
        origin,
        options.module_path.as_deref(),
        options.deny_warnings,
        options.profile,
        Wanted {
            library: false,
            js: JsOutput::default(),
            // Panics have their locations without maps, which a host would
            // read for nothing.
            maps: link::Maps::None,
        },
        cache,
    )?;
    let (output, package, files) = match compiled {
        Compiled::Failed(output) => return Ok(PreparedJs::CompileFailed(output)),
        Compiled::Ready {
            output,
            package,
            made: Made::Directory { files, .. },
        } => (output, package, files),
        Compiled::Ready { .. } => return Err(Ice::new("a run gave no directory").into()),
    };
    let program = host::find(host)?;
    let dir = output::in_cache(cache, &files)?;
    Ok(PreparedJs::Ready(Box::new(JsProgram {
        output,
        command: host::command(&program, &dir, &package, &options.args),
    })))
}

impl JsProgram {
    /// Runs the program in place of this process where the system can, and
    /// otherwise as [`Self::run`] does. The caller has ended its use of the
    /// cache, which must outlive the process.
    ///
    /// # Errors
    ///
    /// A tool error when the host does not start.
    pub fn replace_process(self) -> Result<i32, Error> {
        host::replace_process(self.command)
    }

    /// Runs the program and gives its exit status.
    ///
    /// # Errors
    ///
    /// A tool error when the host does not start.
    pub fn run(self) -> Result<i32, Error> {
        host::run(self.command)
    }
}

/// What a command wants of a build.
#[derive(Clone, Copy)]
struct Wanted {
    /// Whether a package that is a library compiles whole and gives no
    /// files (D-1852).
    library: bool,
    js: JsOutput,
    /// The source maps to write (D-2259).
    maps: link::Maps,
}

/// Checks and compiles the program of `origin`.
fn compile(
    origin: Origin<'_>,
    module_path: Option<&str>,
    deny_warnings: bool,
    profile: Profile,
    wanted: Wanted,
    cache: &Cache,
) -> Result<Compiled, Error> {
    let once = |warm| {
        compile_once(
            origin,
            module_path,
            deny_warnings,
            profile,
            wanted,
            (cache, warm),
        )
    };
    match once(true)? {
        Some(compiled) => Ok(compiled),
        None => once(false)?.ok_or_else(|| Ice::new("a build started again twice").into()),
    }
}

/// [`compile`]. With `warm` it checks only the modules of the package that
/// changed and those whose records are missing (D-2369), and gives `None`
/// when that was not enough: when it needs the body of another, or fails,
/// since a message may need one too.
fn compile_once(
    origin: Origin<'_>,
    module_path: Option<&str>,
    deny_warnings: bool,
    profile: Profile,
    wanted: Wanted,
    (cache, warm): (&Cache, bool),
) -> Result<Option<Compiled>, Error> {
    let mut out = CheckOutput {
        deny_warnings,
        ..CheckOutput::default()
    };
    let front = crate::front_end_family(
        origin,
        frontend::Mode::Build,
        CommandFamily::Js,
        Some(Target::Js),
        &mut out,
        Some(cache),
        Some((!warm, module_path, profile)),
    )?;
    out.sources.sort(&mut out.diagnostics);
    let Some((front, package)) = front.filter(|_| !out.has_errors()) else {
        return Ok(Some(Compiled::Failed(out)));
    };
    let build = Build {
        root: origin.root(),
        front: &front,
        out: &out,
        mir: crate::backend::mir_options_for(profile, None)?,
        wanted,
        cache: Some(cache),
    };
    let made = if wanted.library && module_path.is_none() && front.package_kind == Kind::Library {
        build.library()
    } else {
        let module = start_module(&front, module_path, &package)?;
        build.program(module, &package)
    };
    match made {
        Ok(made) => Ok(Some(Compiled::Ready {
            output: out,
            package,
            made,
        })),
        Err(_) if !front.warm.is_empty() => Ok(None),
        Err(Failure::Diagnostics(diagnostics)) => {
            crate::report_back_end(&mut out, diagnostics);
            Ok(Some(Compiled::Failed(out)))
        }
        Err(Failure::Error(error)) => Err(error),
    }
}

/// The module whose `main` a command runs.
fn start_module(
    front: &Frontend,
    module_path: Option<&str>,
    package: &str,
) -> Result<ModuleId, Error> {
    let path = match module_path {
        Some(text) => crate::parse_module_path(text)
            .ok_or_else(|| Error::new(format!("`{text}` is not a module path")))?,
        // D-1855: only a program has a default entry point.
        None if front.package_kind == Kind::Library => {
            return Err(Error::new(format!(
                "package `{package}` is a library, so `cheby run` needs the path of a module \
                 with `main`"
            )));
        }
        None => ModulePath::root(package),
    };
    front
        .local_module(&path)
        .ok_or_else(|| Error::new(format!("there is no module `{path}` in this package")))
}

/// Why a build gave no files.
enum Failure {
    /// Constants that do not evaluate.
    Diagnostics(Vec<Diagnostic>),
    Error(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

impl From<Ice> for Failure {
    fn from(error: Ice) -> Self {
        Self::Error(error.into())
    }
}

/// One build of a checked package.
/// Evaluates every constant of the package at `root` that exists on `js`
/// through the JS back end with `evaluator`, as `cheby check` does
/// (D-459, D-534, D-2458): the diagnostics of those that fail.
///
/// # Errors
///
/// An [`Error`] if the program cannot be built or the host cannot run it.
pub(crate) fn check_constants(
    root: &Path,
    front: &Frontend,
    out: &CheckOutput,
    cache: Option<&Cache>,
    evaluator: JsEvaluator,
) -> Result<Result<(), Vec<Diagnostic>>, Error> {
    let build = Build {
        root,
        front,
        out,
        mir: crate::backend::mir_options_for(Profile::Debug, None)?,
        wanted: Wanted {
            library: false,
            js: JsOutput::default(),
            maps: link::Maps::None,
        },
        cache,
    };
    let mut wanted = Vec::new();
    for module in build.package_modules(|_| true) {
        wanted.extend(records::constants(front, module)?);
    }
    match consteval::evaluate(&build, &wanted, evaluator) {
        Ok(_) => Ok(Ok(())),
        Err(Failure::Diagnostics(diagnostics)) => Ok(Err(diagnostics)),
        Err(Failure::Error(error)) => Err(error),
    }
}

struct Build<'a> {
    root: &'a Path,
    front: &'a Frontend,
    out: &'a CheckOutput,
    mir: MirOptions,
    wanted: Wanted,
    /// Std's records are computed in this process without one.
    cache: Option<&'a Cache>,
}

impl Build<'_> {
    /// The program that the `main` of `module` is.
    fn program(&self, module: ModuleId, package: &str) -> Result<Made, Failure> {
        let front = self.front;
        let main = front.main_on(module, Target::Js).ok_or_else(|| {
            let path = front.modules.get(module).map(|info| info.path.to_string());
            Error::new(format!(
                "module `{}` has no `main` function",
                path.unwrap_or_default()
            ))
        })?;
        let kind = EntryKind::Main(main.def);
        let request = EntryRequest {
            kind,
            info: main.entry.as_ref(),
        };
        let mut unit =
            crate::backend::lower_entry_unit(front, &self.out.sources, &[request], Target::Js)?;
        cheby_mir::count_lowered_with(&mut unit, &self.mir.for_js())?;
        let mut loaded = front.order.clone();
        loaded.sort_unstable();
        let entries = records::emit(front, None, &loaded, &unit)?;
        let modules = self.closure(&[module]);
        // A release build folds the values of its constants into their
        // readers, so it evaluates them first, as on native. One that
        // evaluates through the JS back end folds none yet (D-2448).
        let natively = consteval::evaluator().is_none();
        let first = match self.mir.release.filter(|_| natively) {
            Some(levers) if levers.inline && levers.consts => {
                Some(self.evaluate(&[Start::Main(main)])?)
            }
            Some(_) | None => None,
        };
        let mut all = self.records(&modules, first.as_ref())?;
        all.push(entries);
        let root = cheby_js::entry_name(kind, "");
        let wanted = self.constants_named(&cheby_js::values::undefined(
            &all.iter().collect::<Vec<_>>(),
            &[&root],
        ))?;
        all.extend(self.constants(&wanted, first)?);
        let embedded = |place: &str| embedded::find(place).map(str::to_owned);
        let mut files = self.files(&embedded)?;
        let entry = link::Entry::Main {
            item: &root,
            program: package,
        };
        self.link(&all, &entry, &mut files)
    }

    /// Compiles every module of a library and evaluates its constants, which
    /// gives no files.
    fn library(&self) -> Result<Made, Failure> {
        let local = self.package_modules(|_| true);
        let all = self.records(&local, None)?;
        let mut wanted = Vec::new();
        for &module in &local {
            wanted.extend(records::constants(self.front, module)?);
        }
        self.constants(&wanted, None)?;
        let embedded = |place: &str| embedded::find(place).map(str::to_owned);
        let mut files = self.files(&embedded)?;
        for record in &all {
            self.foreign(record, &mut files)?;
        }
        Ok(Made::Nothing)
    }

    /// The modules outside std that `keep` names, in build order.
    fn package_modules(&self, keep: impl Fn(ModuleId) -> bool) -> Vec<ModuleId> {
        let is_std = |module| crate::backend::is_std(self.front, module);
        self.front
            .order
            .iter()
            .copied()
            .filter(|&module| !is_std(module) && keep(module))
            .collect()
    }

    /// The modules outside std that `modules` import, themselves included,
    /// in build order.
    fn closure(&self, modules: &[ModuleId]) -> Vec<ModuleId> {
        let mut all: BTreeSet<ModuleId> = modules.iter().copied().collect();
        for &module in modules {
            all.extend(memo::imported(self.front, module));
        }
        self.package_modules(|module| all.contains(&module))
    }

    /// The records of `modules` and of the std modules that the package
    /// loads. A release build folds the values of `first`.
    fn records(
        &self,
        modules: &[ModuleId],
        first: Option<&consts::Evaluated>,
    ) -> Result<Vec<Record>, Failure> {
        let front = self.front;
        let sources = &self.out.sources;
        let std = crate::std_cache::std_modules(front)
            .into_iter()
            .map(|module| Ok(front.modules.try_get(module)?.path.to_string()))
            .collect::<Result<Vec<String>, Ice>>()?;
        let std = self.std(&std)?;
        let mut all = std.records;
        if let Some(levers) = self.mir.release.filter(|levers| levers.inline) {
            let mut units = units::lower_all(front, sources, modules)?;
            let exports = std
                .exports
                .ok_or_else(|| Ice::new("a release build has no exports of std"))?;
            let values = first.map_or_else(ConstValues::new, |first| {
                first.folded(front, exports.literals())
            });
            records::optimize(front, &mut units, Some(&exports), levers, &values)?;
            let units = modules.iter().copied().zip(units).collect();
            all.extend(records::of_optimized(front, units, &self.mir)?);
        } else {
            let memo = Memo::new(front, self.cache, self.mir);
            let found: Result<Vec<_>, Ice> = modules
                .par_iter()
                .map(|&module| Ok((module, memo.find(module, "code")?)))
                .collect();
            let found = found?;
            // A warm build checks the modules whose records are missing
            // (D-2369).
            front.check_missed(
                found
                    .iter()
                    .filter(|(_, found)| found.is_err())
                    .map(|&(module, _)| module),
            )?;
            let own: Vec<Result<Record, Ice>> = found
                .into_par_iter()
                .map(|(module, found)| match found {
                    Ok(record) => Ok(record),
                    Err(missing) => {
                        records::record_of(front, sources, module, &Part::Code, &self.mir)
                            .map(|record| missing.keep(record))
                    }
                })
                .collect();
            for record in own {
                all.push(record?);
            }
        }
        Ok(all)
    }

    /// The records of the std modules `paths`, from the cache when it has
    /// them.
    fn std(&self, paths: &[String]) -> Result<records::Std, Ice> {
        let cache = self.cache.map(|cache| (cache.store.share(), cache.reads));
        let cache = cache.as_ref().map(|(share, reads)| (share, *reads));
        records::of_std(paths, cache, &self.mir)
    }

    /// The records of the std modules that the package loads.
    fn std_records(&self) -> Result<Vec<Record>, Ice> {
        let front = self.front;
        let paths = crate::std_cache::std_modules(front)
            .into_iter()
            .map(|module| Ok(front.modules.try_get(module)?.path.to_string()))
            .collect::<Result<Vec<String>, Ice>>()?;
        Ok(self.std(&paths)?.records)
    }

    /// The constants of the package whose JS names are in `names`.
    fn constants_named(&self, names: &BTreeSet<&str>) -> Result<Vec<DefId>, Ice> {
        let mut found: BTreeMap<String, DefId> = BTreeMap::new();
        for module in self.package_modules(|_| true) {
            let path = self.front.modules.try_get(module)?.path.to_string();
            let Some(own) = self.front.set.get(module) else {
                continue;
            };
            for def in records::constants(self.front, module)? {
                if let Some(item) = own.item(def.index) {
                    let name = self.front.globals.names.get(item.name);
                    found.insert(cheby_js::constant_name(&path, name), def);
                }
            }
        }
        names
            .iter()
            .map(|&name| {
                found
                    .get(name)
                    .copied()
                    .ok_or_else(|| Ice::new(format!("no JS record defines `{name}`")))
            })
            .collect()
    }

    /// Evaluates the constants that `starts` reach.
    fn evaluate(&self, starts: &[Start<'_>]) -> Result<consts::Evaluated, Failure> {
        consts::evaluate(self.front, &self.out.sources, starts, self.mir)?
            .map_err(Failure::Diagnostics)
    }

    /// Prints the constants `wanted`, with the values of `first` when it has
    /// them all.
    fn constants(
        &self,
        wanted: &[DefId],
        first: Option<consts::Evaluated>,
    ) -> Result<Vec<Record>, Failure> {
        let evaluated = match first.filter(|first| first.has_all(wanted)) {
            Some(first) => first,
            None => match consteval::evaluator() {
                Some(evaluator) => consteval::evaluate(self, wanted, evaluator)?,
                None => self.evaluate(&consts::starts(wanted))?,
            },
        };
        let is_std = |module| crate::backend::is_std(self.front, module);
        let memo = Memo::new(self.front, self.cache, self.mir);
        let records = consts::records(self.front, wanted, &evaluated, &is_std, Some(&memo))?;
        Ok(records)
    }

    /// The files of the program whose items `all` defines and that starts at
    /// `entry`.
    fn link(
        &self,
        all: &[Record],
        entry: &link::Entry<'_>,
        files: &mut Files<'_>,
    ) -> Result<Made, Failure> {
        let all: Vec<&Record> = all.iter().collect();
        let linked = link::link(&all, entry, self.wanted.maps != link::Maps::None)?;
        let targets = linked.load(files).map_err(|errors| {
            let text: Vec<String> = errors
                .iter()
                .map(|(used, error)| self.foreign_message(used.as_ref(), error))
                .collect();
            Failure::Error(Error::new(text.join("\n")))
        })?;
        if self.wanted.js.bundle {
            return self.bundle(&linked, &targets, files);
        }
        let mut tree = Tree::new();
        let mut maps = Tree::new();
        for file in linked.directory(&targets, self.wanted.maps, &|name| self.source(name))? {
            if let Some(map) = file.map {
                let beside = match self.wanted.maps {
                    link::Maps::Apart => &mut maps,
                    link::Maps::Linked | link::Maps::None => &mut tree,
                };
                beside.insert(format!("{}.map", file.path), map);
            }
            tree.insert(file.path, file.text);
        }
        for (place, _) in files.iter() {
            if let Some(text) = files.output(place) {
                tree.insert(place.to_owned(), text);
            }
        }
        // For a host written in TypeScript.
        tree.insert(types::PROGRAM_FILE.to_owned(), types::PROGRAM.to_owned());
        if tree.contains_key(foreign::FFI_FILE) {
            tree.insert(types::FFI_FILE.to_owned(), types::FFI.to_owned());
        }
        Ok(Made::Directory { files: tree, maps })
    }

    /// The program as one module.
    fn bundle(
        &self,
        linked: &link::Linked<'_>,
        targets: &link::Targets,
        files: &mut Files<'_>,
    ) -> Result<Made, Failure> {
        let flat = linked.flat(targets, &|name| self.source(name))?;
        let program = bundle::Program {
            text: &flat.text,
            map: flat.map.as_deref(),
            imports: flat.imports,
            run: flat.run,
        };
        let options = bundle::Options {
            map: self.wanted.maps != link::Maps::None,
            minify: self.wanted.js.minify,
        };
        let made = bundle::bundle(files, &program, options).map_err(|errors| {
            let text: Vec<String> = errors.iter().map(ToString::to_string).collect();
            Failure::Error(Error::new(text.join("\n")))
        })?;
        Ok(Made::Bundle {
            text: made.text,
            map: made.map.map(|map| map.to_json_string()),
        })
    }

    /// The text of the source file that diagnostics call `name`.
    fn source(&self, name: &str) -> Option<&str> {
        let files = self.out.sources.files();
        files
            .map(|(_, file)| file)
            .find(|file| file.path() == name)
            .map(cheby_diag::SourceFile::text)
            .or_else(|| {
                let path = name.strip_prefix("std/")?.strip_suffix(".cheby")?;
                Some(crate::std_lib::find(&path.replace('/', "::"))?.source)
            })
    }

    /// The message of an error in a foreign file. One without a place of its
    /// own is at the `@external` that names the file.
    fn foreign_message(&self, used: Option<&ForeignUse>, error: &foreign::Error) -> String {
        let place = used
            .filter(|_| error.place.is_none())
            .and_then(|used| self.external_span(used))
            .and_then(|span| self.out.sources.location(span));
        match place {
            Some(place) => format!("{place}: {error}"),
            None => error.to_string(),
        }
    }

    /// The `@external` of `used`.
    fn external_span(&self, used: &ForeignUse) -> Option<Span> {
        let module = self.front.order.iter().copied().find(|&module| {
            let info = self.front.modules.get(module);
            info.is_some_and(|info| info.path.to_string() == used.module)
        })?;
        let fns = &self.front.checked_quiet(module)?.thir.fns;
        fns.iter()
            .filter_map(|f| f.js_external.as_ref())
            .find(|e| *e.module == *used.file && *e.name == *used.name)
            .map(|e| e.span)
    }

    /// Reads the foreign files that a library's module names.
    fn foreign(&self, record: &Record, files: &mut Files<'_>) -> Result<(), Failure> {
        for symbol in &record.symbols {
            if let Symbol::Foreign { module, file, name } = symbol
                && let Err(error) = files.external(&link::module_dir(module), file, name)
            {
                let used = ForeignUse {
                    module: module.to_string(),
                    file: file.to_string(),
                    name: name.to_string(),
                };
                let message = self.foreign_message(Some(&used), &error);
                return Err(Error::new(message).into());
            }
        }
        Ok(())
    }

    /// The foreign files of the build, none of which is read yet.
    fn files<'f>(
        &self,
        embedded: &'f dyn Fn(&str) -> Option<String>,
    ) -> Result<Files<'f>, Failure> {
        let mut files = Files::new(embedded);
        let front = self.front;
        files
            .add_package(ForeignPackage {
                dir: cheby_js::package_dir(&front.package_name),
                root: self.root.to_path_buf(),
                shown: String::new(),
            })
            .map_err(|e| foreign_error(&e))?;
        for (identity, root, shown) in &front.dependency_roots {
            files
                .add_package(ForeignPackage {
                    dir: cheby_js::package_dir(identity),
                    root: root.clone(),
                    shown: format!("{shown}/"),
                })
                .map_err(|e| foreign_error(&e))?;
        }
        Ok(files)
    }
}

/// A foreign file that is missing or wrong is a tool error (D-2258).
fn foreign_error(error: &foreign::Error) -> Failure {
    Failure::Error(Error::new(error.to_string()))
}
