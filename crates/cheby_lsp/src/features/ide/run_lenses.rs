//! Run lenses (X §7.2, D-1397, D-2167): "▶ Run test" on each top-level
//! test with a plain name and "▶ Run" on a top-level `fn main`, in an own
//! module, each only when `clientCommands` lists its command,
//! `cheby.runTest` or `cheby.runMain` (D-1378). A lens carries the
//! command line and the folder it runs in, as plain paths in the
//! platform's form (D-2167). It starts no child and reads no facts: the
//! tree and the resolution are all it reads.
//!
//! In a package a test's lens runs `cheby test --module m "m \"name\""`
//! and `main`'s `cheby run m`, the root module included, so that it also
//! runs in a library, where `cheby run` with no path is a tool error
//! (D-1855, D-2182), in the package root. In a single-file session
//! (D-1949) they run `cheby test FILE "script \"name\""` and `cheby run
//! FILE` in the file's folder. A file under the `src/` of the nearest
//! package above it, which the server serves alone though the CLI refuses
//! to take it alone, gets none (D-2182): the provider applies the CLI's
//! rule through `cheby_driver::find_package_root`, so it reads the disk.
//! The name is the decoded string, not escaped (X §0 item 4), and the
//! filter matches by substring, so the lens of `a` also runs a test `a"
//! b` of the same module, which D-2167 accepts. Since `--module m` takes
//! `m`'s submodules too, the lens of a test of `m` also runs a test of the
//! same name in a submodule whose path ends in `m`'s, such as
//! `app::webapp` for `app` (D-2183). A std checkout's session gets no run
//! lens, since its tests run through `cargo xtask test-std` (D-2167).
//!
//! The lens runs on `native` when the test or the `main` exists there, by
//! its own targets, its module's `@!target` and the package's targets, and
//! says no target, so its command is the one above. One that exists on
//! `js` alone gets `--target js` after `run` or `test` (D-2261, D-2410):
//! without it `cheby test` never runs such a test (D-597), and `cheby run`
//! takes no such `main` (D-1333, D-2182). The targets are the run's, after
//! `analysis.target`, so with `"js"` every lens runs on `js`. A test whose
//! name has an interpolation, or whose string is not closed, has no name to
//! filter by and gets no lens.

use std::path::{Path, PathBuf};

use cheby_driver::analysis::{DefKind, FileLocation, ItemDef, ModulePath, Target};
use cheby_syntax::ast::{AstNode, StringLit, TestDecl};

use super::lenses::{Lens, LensCommand, LensCx};

/// The client's command of a test's lens (D-1378).
pub(crate) const RUN_TEST: &str = "cheby.runTest";

/// The client's command of `main`'s lens (D-1378).
pub(crate) const RUN_MAIN: &str = "cheby.runMain";

/// The title of a test's lens (X §7.2).
const RUN_TEST_TITLE: &str = "▶ Run test";

/// The title of `main`'s lens (X §7.2).
const RUN_MAIN_TITLE: &str = "▶ Run";

/// The run lenses of the document (module doc), in item order.
pub(crate) fn provide(cx: &LensCx<'_>) -> Vec<Lens> {
    let tests = listed(cx, RUN_TEST);
    let main = listed(cx, RUN_MAIN);
    let snapshot = &*cx.analyzed.snapshot;
    if !(tests || main) || snapshot.is_std_checkout() || !cx.view.is_own() {
        return Vec::new();
    }
    let (Some(tree), Some(resolved), Some(module)) =
        (cx.view.tree(), cx.view.resolved(), cx.view.path())
    else {
        return Vec::new();
    };
    let Some(place) = Place::of(cx) else {
        return Vec::new();
    };
    let names = &snapshot.globals().names;
    resolved
        .items
        .iter()
        .filter_map(|item| {
            // The module's targets are the package's with its `@!target`
            // (D-597).
            let on =
                |target| resolved.targets.contains(target) && item.attrs.targets.contains(target);
            let target = [Target::Native, Target::Js].into_iter().find(|&t| on(t))?;
            Some((item, target))
        })
        .filter_map(|(item, target)| match item.kind {
            DefKind::Test if tests => {
                let name = tree
                    .node(item.node)
                    .and_then(TestDecl::cast)
                    .and_then(TestDecl::name)
                    .and_then(test_name)?;
                Some(lens(
                    item,
                    RUN_TEST_TITLE,
                    RUN_TEST,
                    place.test(module, &name, target),
                ))
            }
            // Only top-level items are in `items`, and a `Fn` has no parent.
            DefKind::Fn if main && names.get(item.name) == "main" => {
                let run = place.run(module, target);
                Some(lens(item, RUN_MAIN_TITLE, RUN_MAIN, run))
            }
            DefKind::Test
            | DefKind::Check
            | DefKind::Fn
            | DefKind::Type
            | DefKind::Alias
            | DefKind::Const
            | DefKind::Interface
            | DefKind::InterfaceFn
            | DefKind::Ctor => None,
        })
        .collect()
}

/// Whether `clientCommands` lists `command`: each lens needs its own
/// (D-2167).
fn listed(cx: &LensCx<'_>, command: &str) -> bool {
    cx.client_commands.iter().any(|listed| listed == command)
}

/// A test's decoded name (X §0 item 4), or `None` for one with an
/// interpolation or an unclosed string.
fn test_name(lit: StringLit<'_>) -> Option<String> {
    if !lit.is_terminated() {
        return None;
    }
    lit.plain_value()
}

/// The lens on `item`'s name: a test's string literal, or `main`.
fn lens(item: &ItemDef, title: &str, command: &'static str, run: Run) -> Lens {
    Lens {
        range: item.name_span.range,
        title: title.to_owned(),
        command: LensCommand::Client {
            command,
            argv: run.argv,
            cwd: run.cwd,
        },
    }
}

/// A command line and its folder.
struct Run {
    argv: Vec<String>,
    cwd: PathBuf,
}

/// Where the session's commands run (D-2167).
enum Place<'a> {
    /// A package: `--module` and module paths, in the package root.
    Package { root: &'a Path },
    /// A single-file session (D-1949): the file, by its plain path, in
    /// its folder.
    File { file: &'a str, folder: &'a Path },
}

impl<'a> Place<'a> {
    /// The place of `cx`'s document: `LensCx.root` in a package, the
    /// file in a single-file session. `None` for a file with no place on
    /// disk, for a single file under the `src/` of the nearest package
    /// above it, which the CLI refuses to take alone (D-1949, D-2182), or
    /// for a package root or a file whose path is not UTF-8, which a
    /// command line as JSON cannot carry: the document then shows no run
    /// lens, and its other lenses stay.
    fn of(cx: &LensCx<'a>) -> Option<Self> {
        if let Some(root) = cx.root {
            root.to_str()?;
            return Some(Self::Package { root });
        }
        let snapshot = &*cx.analyzed.snapshot;
        let path = match snapshot.location(cx.view.file()?)? {
            FileLocation::Package(path) => path.as_path(),
            FileLocation::Std(_) | FileLocation::Dependency(_) | FileLocation::Synthetic => {
                return None;
            }
        };
        if module_of_package(path) {
            return None;
        }
        Some(Self::File {
            file: path.to_str()?,
            folder: path.parent()?,
        })
    }

    /// The command line of the test `name` of `module` on `target`.
    fn test(&self, module: &ModulePath, name: &str, target: Target) -> Run {
        let filter = format!("{module} \"{name}\"");
        match *self {
            Self::Package { root } => Run {
                argv: command("test", target, &["--module", &module.to_string(), &filter]),
                cwd: root.to_path_buf(),
            },
            Self::File { file, folder } => Run {
                argv: command("test", target, &[file, &filter]),
                cwd: folder.to_path_buf(),
            },
        }
    }

    /// The command line of `module`'s `main` on `target`: its module path,
    /// the root module's included (D-2182).
    fn run(&self, module: &ModulePath, target: Target) -> Run {
        match *self {
            Self::Package { root } => Run {
                argv: command("run", target, &[&module.to_string()]),
                cwd: root.to_path_buf(),
            },
            Self::File { file, folder } => Run {
                argv: command("run", target, &[file]),
                cwd: folder.to_path_buf(),
            },
        }
    }
}

/// Whether `path`, a single file, lies under the `src/` of the nearest
/// package above it: the CLI's rule for a file it refuses to take alone
/// (`cheby_cli`'s `single.rs`, D-1949, D-2182).
fn module_of_package(path: &Path) -> bool {
    path.parent()
        .and_then(cheby_driver::find_package_root)
        .is_some_and(|root| path.starts_with(root.join("src")))
}

/// `cheby sub rest`, with `--target js` after `sub` for `js`. `native` is
/// what the CLI takes without the flag wherever it is there (D-2261), so
/// its command says nothing.
fn command(sub: &str, target: Target, rest: &[&str]) -> Vec<String> {
    let flag: &[&str] = match target {
        Target::Native => &[],
        Target::Js => &["--target", "js"],
    };
    ["cheby", sub]
        .iter()
        .chain(flag)
        .chain(rest)
        .map(|word| (*word).to_owned())
        .collect()
}

#[cfg(test)]
#[path = "run_lenses_tests.rs"]
mod tests;
