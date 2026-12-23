//! What `cheby verify` reads before it proves (§13.14.2): the manifest's
//! `[verify]` and the module paths of the command line (D-2571, D-2708,
//! D-2709).
//!
//! - Without a `[verify]` table the command is a tool error that names the
//!   table, so verification is opt-in (D-2349, D-2571).
//! - A path of `modules` that names no module of `src/` is a tool error
//!   with the message of `cheby run` (D-464, D-2708): the manifest cannot
//!   tell, since it does not read `src/`.
//! - A module path of the command line must be one of `modules`. A
//!   malformed path, one that names no module and one of a module that is
//!   not verified are tool errors (D-2571).
//!
//! A manifest with errors gives [`VerifyStart::ManifestErrors`]: the
//! command's check reports them as `cheby check` does.

use std::path::Path;

use cheby_package::{Manifest, ModulePath, VerifyLevel};

use crate::{Error, Target, parse_module_path};

/// What `cheby verify` proves in a run (D-2571).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyPlan {
    /// `[verify] level` (D-2347).
    pub level: VerifyLevel,
    /// The target whose integer range bounds overflow at the strict level,
    /// and the one the package is checked for; `None` at the first level,
    /// where the package is checked for every target it has.
    pub target: Option<Target>,
    /// The verified modules this run proves, in the order of `modules`:
    /// those the command line names, or every one without a path.
    pub modules: Vec<String>,
    /// Every verified module, in the order of `modules` in the manifest: the
    /// proof file keeps the lines of those this run leaves out.
    pub verified: Vec<String>,
}

impl VerifyPlan {
    /// The plan of a run over std itself, which has no verified module: its
    /// pairs are proved at the first level, which holds in a build at either
    /// (D-3042).
    #[must_use]
    pub const fn of_std() -> Self {
        Self {
            level: VerifyLevel::First,
            target: None,
            modules: Vec::new(),
            verified: Vec::new(),
        }
    }
}

/// How `cheby verify` starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyStart {
    /// The manifest has errors, which a check of the package reports.
    ManifestErrors,
    /// The manifest is valid and names what to prove.
    Plan(VerifyPlan),
}

/// The plan of `cheby verify [module_path…]` for the package at `root`,
/// with `requested` the paths of the command line (D-2571, D-2708).
///
/// # Errors
///
/// A tool error for a manifest that cannot be read, a manifest without
/// `[verify]`, a verified module that is not in `src/`, and a path of the
/// command line that is malformed, names no module, or names a module
/// that `modules` leaves out.
pub fn verify_plan(root: &Path, requested: &[String]) -> Result<VerifyStart, Error> {
    let mut sources = cheby_diag::SourceMap::new();
    let mut diagnostics = Vec::new();
    let manifest = Manifest::load(root, &mut sources, &mut diagnostics)?;
    let manifest = match manifest {
        Some(manifest) if !diagnostics.iter().any(cheby_diag::Diagnostic::is_error) => manifest,
        _ => return Ok(VerifyStart::ManifestErrors),
    };
    let Some(verify) = manifest.verify else {
        return Err(Error::new(
            "`cheby verify` needs a `[verify]` table in `cheby.toml` that names the modules \
             to prove, such as `modules = [\"app::billing\"]`"
                .replace("app", &manifest.name),
        ));
    };
    // Module discovery reports bad file names as diagnostics, which the
    // check reports again; here only the paths matter.
    let mut ignored = Vec::new();
    let found: Vec<ModulePath> = cheby_package::discover(root, &manifest.name, &mut ignored)?
        .into_iter()
        .map(|module| module.path)
        .collect();
    let exists = |text: &str| parse_module_path(text).is_some_and(|path| found.contains(&path));
    if let Some(missing) = verify.modules.iter().find(|module| !exists(module)) {
        return Err(Error::new(format!(
            "there is no module `{missing}` in this package, which `[verify]` names in \
             `modules`"
        )));
    }
    let mut modules = Vec::new();
    for text in requested {
        if parse_module_path(text).is_none() {
            return Err(Error::new(format!("`{text}` is not a module path")));
        }
        if !verify.modules.contains(text) {
            return Err(Error::new(if exists(text) {
                format!("module `{text}` is not verified: `[verify]` leaves it out of `modules`")
            } else {
                format!("there is no module `{text}` in this package")
            }));
        }
    }
    for module in &verify.modules {
        if requested.is_empty() || requested.contains(module) {
            modules.push(module.clone());
        }
    }
    Ok(VerifyStart::Plan(VerifyPlan {
        level: verify.level,
        target: verify.target,
        modules,
        verified: verify.modules,
    }))
}

/// What the prover of `cheby verify` reads (§13.14): the checked bodies of
/// every module that the package's check reached, std's and those of its
/// dependencies included, with the interfaces and the names that their ids
/// refer to. A proof may read bodies across modules, since it reads a
/// function called in a contract as a definition (D-2351): the locality
/// rule is a rule of type checking (D-246).
pub struct VerifyInput {
    pub(crate) front: Front,
}

/// The front end that checked what the prover reads.
pub(crate) enum Front {
    /// The package's.
    Package(Box<crate::frontend::Frontend>),
    /// Std's own, which holds every module of std (D-3043).
    Std(std::sync::Arc<crate::std_cache::CheckedStd>),
}

impl std::ops::Deref for Front {
    type Target = crate::frontend::Frontend;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Package(front) => front,
            Self::Std(std) => &std.front,
        }
    }
}

impl std::fmt::Debug for VerifyInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifyInput")
            .field("package", &self.front.package_name)
            .finish_non_exhaustive()
    }
}

impl VerifyInput {
    /// The interners of the run: names and types.
    #[must_use]
    pub fn globals(&self) -> &cheby_iface::Globals {
        &self.front.globals
    }

    /// Every module of the run, by id.
    #[must_use]
    pub fn modules(&self) -> &cheby_iface::ModuleTable {
        &self.front.modules
    }

    /// Every module's interface.
    #[must_use]
    pub fn interfaces(&self) -> &cheby_iface::InterfaceSet {
        &self.front.set
    }

    /// The checked bodies of `module`, if it was checked.
    #[must_use]
    pub fn bodies(&self, module: cheby_iface::ModuleId) -> Option<&cheby_types::thir::Module> {
        self.front
            .checked_quiet(module)
            .map(|checked| &checked.thir)
    }

    /// The checks of the function or check `f`, in the order that the lines
    /// of `cheby.proofs` count them (D-2880).
    #[must_use]
    pub fn checks(&self, f: &cheby_types::thir::FnDef) -> Vec<cheby_types::thir::Check> {
        crate::proofs::checks_of(&self.front, f)
    }

    /// The hashes of the package's lines (D-2881).
    #[must_use]
    pub fn hasher(&self) -> crate::proofs::Hasher<'_> {
        crate::proofs::Hasher::new(&self.front)
    }

    /// The package's module at `path`, such as `app::billing`.
    #[must_use]
    pub fn local_module(&self, path: &str) -> Option<cheby_iface::ModuleId> {
        parse_module_path(path).and_then(|path| self.front.local_module(&path))
    }

    /// The package's name, the first segment of its module paths.
    #[must_use]
    pub fn package_name(&self) -> &str {
        &self.front.package_name
    }
}

/// The checked package at `root` for the prover, checked for `target` or
/// for every target of the package: the check's diagnostics, and the
/// bodies when it has no error. The front end runs without the cache, so
/// every module the package reaches has its bodies (D-1250's warm hits
/// have none).
///
/// # Errors
///
/// As [`crate::check_with`].
pub fn verify_input(
    root: &Path,
    target: Option<Target>,
) -> Result<(crate::CheckOutput, Option<VerifyInput>), Error> {
    let mut out = crate::CheckOutput::default();
    let front = crate::front_end_for(
        crate::Origin::Package(root),
        crate::frontend::Mode::Check,
        target,
        &mut out,
        None,
    )?;
    out.sources.sort(&mut out.diagnostics);
    let input = front
        .filter(|_| !out.has_errors())
        .map(|(front, _)| VerifyInput {
            front: Front::Package(Box::new(front)),
        });
    Ok((out, input))
}

/// The standard library that this toolchain embeds, for the prover: what
/// `cheby verify --std` proves the pairs of (D-3043). It is checked whole, in
/// a front end of its own.
///
/// # Errors
///
/// An internal error when std does not check.
pub fn verify_std_input() -> Result<VerifyInput, Error> {
    let checked = crate::std_cache::checked_std()?;
    Ok(VerifyInput {
        front: Front::Std(checked),
    })
}

impl VerifyInput {
    /// The files of std's own check, for the source text of its clauses:
    /// `None` for a package's, whose files the check's output has.
    #[must_use]
    pub fn std_sources(&self) -> Option<&cheby_diag::SourceMap> {
        match &self.front {
            Front::Package(_) => None,
            Front::Std(std) => Some(&std.sources),
        }
    }

    /// Whether std's own proof file has the line of the pair of the interface
    /// `iface` and the type `ty`, which a proof of the package may then rely on:
    /// never for std itself, whose file the run renews.
    #[must_use]
    pub fn holds_in_std(&self, iface: cheby_iface::DefId, ty: cheby_iface::DefId) -> bool {
        self.std_sources().is_none() && crate::proofs::std_pairs(&self.front).holds(iface, ty)
    }

    /// Whether the pair of the interface `iface` and the type `ty` is one of
    /// std's, with whether std's own proof file has its line: such a pair is
    /// proved with the toolchain, and by no package (D-3042).
    #[must_use]
    pub fn std_pair(&self, iface: cheby_iface::DefId, ty: cheby_iface::DefId) -> Option<bool> {
        self.hasher()
            .is_std_pair(iface, ty)
            .then(|| crate::proofs::std_pairs(&self.front).holds(iface, ty))
    }
}
