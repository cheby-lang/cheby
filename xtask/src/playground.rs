//! `cargo xtask check-playground` (D-3013): type-checks the playground's
//! compiler against this checkout, for `wasm32-wasip1`.
//!
//! The playground, <https://github.com/cheby-lang/playground>, builds the
//! compiler and the language server for the browser from its own crate,
//! `compiler/`, at a pinned commit of this repository (D-2447). No other
//! build here compiles the workspace for `wasm32-wasip1`, and none uses the
//! crates' interfaces as the playground does. So a change could break the
//! playground, and nobody would see it until its pin moves.
//!
//! The command lays the playground out under `target/check-playground`:
//! its `compiler/` and `vendor/` as they are, and this checkout where the
//! submodule `cheby/` would be. It then runs `cargo check` there, which
//! compiles nothing to WebAssembly and links nothing. `Cargo.lock` is a copy
//! too, so cargo may bring it up to date with this checkout's dependencies.
//!
//! The playground is the one `--playground` names, or a sibling
//! `../playground`, or else its `main` from GitHub. The nightly workflow
//! runs the command.

use std::path::{Path, PathBuf};
use std::process::Command;

const UPSTREAM: &str = "https://github.com/cheby-lang/playground.git";

/// The target of the playground's compiler (D-2447).
const TARGET: &str = "wasm32-wasip1";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The playground's checkout. Defaults to `../playground`, then to a
    /// clone of its `main`.
    #[arg(long)]
    playground: Option<PathBuf>,
}

pub(crate) fn run(root: &Path, args: &Args) -> Result<(), String> {
    let work = root.join("target/check-playground");
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let playground = match &args.playground {
        Some(dir) => dir.clone(),
        None => find(root, &work)?,
    };
    if !playground.join("compiler/Cargo.toml").is_file() {
        return Err(format!(
            "{} has no compiler/Cargo.toml: it is not a checkout of the playground",
            playground.display()
        ));
    }
    println!("checking {} for {TARGET}", playground.display());
    for dir in ["compiler", "vendor"] {
        mirror(&playground.join(dir), &work.join(dir))?;
    }
    link(root, &work.join("cheby"))?;
    let status = Command::new("cargo")
        .args(["check", "--lib", "--target", TARGET])
        .current_dir(work.join("compiler"))
        .env("CARGO_TARGET_DIR", work.join("target"))
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        println!("the playground's compiler builds against this checkout");
        Ok(())
    } else {
        Err(format!(
            "the playground's compiler does not build against this checkout. If the target is \
             missing, run `rustup target add {TARGET}`. If an interface has changed, change \
             `compiler/` in the playground too"
        ))
    }
}

/// The sibling checkout, or a fresh clone of `main` under `work`.
fn find(root: &Path, work: &Path) -> Result<PathBuf, String> {
    let sibling = root.join("../playground");
    if sibling.join("compiler/Cargo.toml").is_file() {
        return Ok(sibling);
    }
    let clone = work.join("playground");
    if clone.exists() {
        std::fs::remove_dir_all(&clone).map_err(|e| format!("{}: {e}", clone.display()))?;
    }
    println!("cloning the playground from {UPSTREAM}");
    let status = Command::new("git")
        .args(["clone", "--quiet", "--depth", "1", UPSTREAM])
        .arg(&clone)
        .status()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if status.success() {
        Ok(clone)
    } else {
        Err(format!("cannot clone {UPSTREAM}"))
    }
}

/// Makes the directory `to` a copy of `from`, without `target` directories.
/// A file that has not changed is left alone, so that cargo does not build
/// it again.
fn mirror(from: &Path, to: &Path) -> Result<(), String> {
    let failed = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    std::fs::create_dir_all(to).map_err(|e| failed(to, e))?;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(from).map_err(|e| failed(from, e))? {
        let name = entry.map_err(|e| failed(from, e))?.file_name();
        if name != "target" {
            names.push(name);
        }
    }
    for entry in std::fs::read_dir(to).map_err(|e| failed(to, e))? {
        let entry = entry.map_err(|e| failed(to, e))?;
        if !names.contains(&entry.file_name()) {
            let path = entry.path();
            let removed = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            removed.map_err(|e| failed(&path, e))?;
        }
    }
    for name in names {
        let (source, copy) = (from.join(&name), to.join(&name));
        if source.is_dir() {
            mirror(&source, &copy)?;
            continue;
        }
        let bytes = std::fs::read(&source).map_err(|e| failed(&source, e))?;
        if std::fs::read(&copy).ok().as_ref() != Some(&bytes) {
            std::fs::write(&copy, bytes).map_err(|e| failed(&copy, e))?;
        }
    }
    Ok(())
}

/// Makes `link` a symbolic link to the directory `to`.
fn link(to: &Path, link: &Path) -> Result<(), String> {
    if link.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(to, link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(to, link);
    made.map_err(|e| format!("{}: {e}", link.display()))
}

#[cfg(test)]
mod tests {
    use super::mirror;

    /// D-3013: the copy follows its source, and an unchanged file keeps its
    /// time, which cargo reads.
    #[test]
    fn mirror_follows_the_source() {
        let dir = cheby_test_support::cache::FreshDir::create("check-playground").unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir_all(from.join("src")).unwrap();
        std::fs::create_dir_all(from.join("target")).unwrap();
        std::fs::write(from.join("src/lib.rs"), "one").unwrap();
        std::fs::write(from.join("Cargo.lock"), "old").unwrap();
        mirror(&from, &to).unwrap();
        assert!(!to.join("target").exists());
        let time = |path: &str| {
            std::fs::metadata(to.join(path))
                .unwrap()
                .modified()
                .unwrap()
        };
        let before = time("src/lib.rs");
        std::fs::remove_file(from.join("Cargo.lock")).unwrap();
        std::fs::write(from.join("build.rs"), "new").unwrap();
        mirror(&from, &to).unwrap();
        assert_eq!(time("src/lib.rs"), before);
        assert!(!to.join("Cargo.lock").exists());
        assert_eq!(std::fs::read_to_string(to.join("build.rs")).unwrap(), "new");
    }
}
