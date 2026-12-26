//! Names the sanitizer's runtime for a `--cfg cheby_sanitize` build
//! (D-1337): `CHEBY_SANITIZER_RUNTIME`, the file in the toolchain that
//! built this crate, which `link::SANITIZER_RUNTIME` reads. Every other
//! build sets nothing, so a shipped `cheby` links as D-933 says.
//!
//! rustc links a sanitizer's runtime into executables and leaves it out of
//! a staticlib, so `libcheby_rt_exe.a` does not hold it, and `cheby build`
//! has to name it. The toolchain's own runtime is the one that matches the
//! instrumentation; a C compiler's `-fsanitize=` would bring another.
//!
//! A build that sets the cfg without `-Zsanitizer=` is not instrumented:
//! it only compiles the cfg's code, as CI's `sanitize-cfg` job does on a
//! stable toolchain, which ships no sanitizer runtime (D-1561). It sets
//! nothing too, so its `cheby` links as a shipped one.
//!
//! Without the feature `bundled-linker` it also names the toolchain's
//! `rust-lld`, `CHEBY_TOOLCHAIN_LLD`, which `linker::toolchain_lld` reads
//! (D-3180), and on Windows `CHEBY_TOOLCHAIN_LLD_COPY`, the same file under
//! the name that a PDB holds (D-3254). A release has the feature, so no path
//! of the machine that built it is in `cheby`.

use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_BUNDLED_LINKER").is_none()
        && let Some(lld) = rust_lld()?
    {
        println!("cargo::rustc-env=CHEBY_TOOLCHAIN_LLD={}", lld.display());
        if env::var("HOST")?.contains("windows") {
            let copy = named_copy(&lld)?;
            println!(
                "cargo::rustc-env=CHEBY_TOOLCHAIN_LLD_COPY={}",
                copy.display()
            );
        }
    }
    let Ok(sanitizer) = env::var("CARGO_CFG_CHEBY_SANITIZE") else {
        return Ok(());
    };
    if !instrumented() {
        return Ok(());
    }
    let short = match sanitizer.as_str() {
        "address" => "asan",
        "thread" => "tsan",
        other => return Err(format!("no runtime known for `cheby_sanitize={other}`").into()),
    };
    let extension = if env::var("CARGO_CFG_TARGET_OS")? == "macos" {
        "dylib"
    } else {
        "a"
    };
    let runtime = sysroot()?
        .join("lib/rustlib")
        .join(env::var("TARGET")?)
        .join(format!("lib/librustc-nightly_rt.{short}.{extension}"));
    if !runtime.is_file() {
        return Err(format!("{}: no such runtime", runtime.display()).into());
    }
    println!(
        "cargo::rustc-env=CHEBY_SANITIZER_RUNTIME={}",
        runtime.display()
    );
    Ok(())
}

/// The toolchain's `rust-lld`, when this crate is built for the host.
fn rust_lld() -> Result<Option<PathBuf>, Box<dyn Error>> {
    let host = env::var("HOST")?;
    if host != env::var("TARGET")? {
        return Ok(None);
    }
    let name = if host.contains("windows") {
        "rust-lld.exe"
    } else {
        "rust-lld"
    };
    let lld = sysroot()?
        .join("lib/rustlib")
        .join(host)
        .join("bin")
        .join(name);
    Ok(lld.is_file().then_some(lld))
}

/// `lld` under the name `linker::COFF_NAME`: on Windows it writes the name of
/// its file into a PDB, and every host has to write the same one (D-3254).
fn named_copy(lld: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let copy = PathBuf::from(env::var("OUT_DIR")?).join("lld-link.exe");
    let length = |path: &Path| fs::metadata(path).map(|meta| meta.len()).ok();
    // One that is there may run, and Windows then replaces no file.
    if length(&copy) != length(lld) {
        let _ = fs::remove_file(&copy);
        if fs::hard_link(lld, &copy).is_err() {
            fs::copy(lld, &copy)?;
        }
    }
    Ok(copy)
}

/// The directory of the toolchain that builds this crate.
fn sysroot() -> Result<PathBuf, Box<dyn Error>> {
    let out = Command::new(env::var("RUSTC")?)
        .args(["--print", "sysroot"])
        .output()?;
    if !out.status.success() {
        return Err("`rustc --print sysroot` failed".into());
    }
    Ok(Path::new(String::from_utf8(out.stdout)?.trim()).to_owned())
}

/// Whether rustc instruments this crate: its flags hold `-Zsanitizer=<s>`,
/// as one argument or as `-Z` and `sanitizer=<s>`.
fn instrumented() -> bool {
    let flags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let mut previous = "";
    flags.split('\x1f').any(|flag| {
        let found = flag.starts_with("-Zsanitizer=")
            || (previous == "-Z" && flag.starts_with("sanitizer="));
        previous = flag;
        found
    })
}
