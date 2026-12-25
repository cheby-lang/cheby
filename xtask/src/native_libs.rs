//! `cargo xtask check-native-libs` (D-933, D-943; D-1113):
//! checks the system-library list `cheby_link` records for the host
//! against what Rust says the runtime archive needs, and that the system
//! loader opens every recorded file, so the list never drifts from Rust
//! and E0053's build resolver never misses a library (a false E0053).
//!
//! 1. `cargo rustc -p cheby_rt_exe --lib -- --print native-static-libs`:
//!    the libraries of the note, in order, must be the list's names.
//! 2. On macOS, the `MACOSX_DEPLOYMENT_TARGET` that `.cargo/config.toml`
//!    sets for the workspace's builds must be the recorded minimum
//!    version, and `rustc --print deployment-target` must take it (D-2766).
//! 3. Each recorded file opens with `dlopen`.
//! 4. On Linux with glibc, the table of the stub libraries that a link
//!    without `cc` uses (D-2473, D-2758): every name the runtime archive
//!    imports is a row of `cheby_link::glibc::STUB_SYMBOLS`, a name of the
//!    start code or of the linker, or a weak name that glibc 2.28 lacks
//!    and `UNRESOLVED_WEAK` lists; a missing row is printed with the
//!    host's library and version, for the developer to check at glibc
//!    2.28. The archive is the one `--archive` names, such as the release
//!    build's in the release workflow, or else the one step 1 built.
//! 5. Every row holds on the host's glibc (`glibc::host::check_row`): its
//!    library defines its version, the name exists at it, and it is the
//!    newest version of the name at glibc 2.28.
//!    So does every function of the list that a package's `@external`s are
//!    bound by (`glibc::host::check_function`, D-3185).
//! 6. On macOS, the text stubs that a link with `lld` alone writes from
//!    the archive's imports (`cheby_link::macho`, D-2797): the host's
//!    `libSystem.B.dylib` defines every name of `libSystem`'s stub, and
//!    `libiconv.2.dylib` every name of libiconv's interface, so that no
//!    executable fails to load for a name its stub claims.
//!
//! On Windows it only opens the files: a link there takes the libraries of
//! Microsoft that `cargo xtask windows-link` checks (D-3136).

use std::path::{Path, PathBuf};
use std::process::Command;

use cheby_link::native_libs;

pub(crate) fn run(root: &Path, archive: Option<&Path>) -> Result<(), String> {
    let mut failures: usize = 0;
    let printed = if cfg!(windows) {
        Vec::new()
    } else {
        printed_libs(root)?
    };
    let recorded: Vec<String> = native_libs::native_libs()
        .iter()
        .map(|lib| lib.name.to_owned())
        .collect();
    if cfg!(windows) {
        println!("note  native-static-libs: `cargo xtask windows-link` checks them");
    } else if printed == recorded {
        println!("ok    native-static-libs: {}", printed.join(" "));
    } else {
        failures = failures.saturating_add(1);
        println!(
            "FAIL  native-static-libs: rustc prints `{}`, `cheby_link::native_libs` records `{}`",
            printed.join(" "),
            recorded.join(" ")
        );
    }
    if cfg!(target_os = "macos") {
        let min = deployment_target(root)?;
        if native_libs::macos_min_version() == Some(min.as_str()) {
            println!("ok    deployment target: {min}");
        } else {
            failures = failures.saturating_add(1);
            println!(
                "FAIL  deployment target: rustc says {min}, `cheby_link::native_libs` records {:?}",
                native_libs::macos_min_version()
            );
        }
    }
    for lib in native_libs::native_libs() {
        match native_libs::open(lib) {
            Ok(()) => println!("ok    -l{} opens as {}", lib.name, lib.file),
            Err(e) => {
                failures = failures.saturating_add(1);
                println!("FAIL  -l{}: {e}", lib.name);
            }
        }
    }
    if cfg!(all(target_os = "linux", target_env = "gnu")) {
        let archive = archive.map_or_else(|| default_archive(root), Path::to_path_buf);
        failures = failures.saturating_add(stubs(&archive)?);
    } else if cfg!(target_os = "macos") {
        let archive = archive.map_or_else(|| default_archive(root), Path::to_path_buf);
        failures = failures.saturating_add(macho_stubs(&archive)?);
    }
    match failures {
        0 => {
            println!("check-native-libs: the list matches the archive, and every file opens");
            Ok(())
        }
        n => Err(format!("{n} checks of the native-library list failed")),
    }
}

/// The libraries `rustc` prints for the archive crate, as `-l` names,
/// with a macOS `-framework <name>` kept as `framework=<name>`.
fn printed_libs(root: &Path) -> Result<Vec<String>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let out = Command::new(cargo)
        .current_dir(root)
        .args([
            "rustc",
            // The note is parsed, so a color code must not end its last word.
            "--color",
            "never",
            "--package",
            "cheby_rt_exe",
            "--lib",
            "--",
            "--print",
            "native-static-libs",
        ])
        .output()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(format!("cannot build `cheby_rt_exe`:\n{stderr}"));
    }
    let line = stderr
        .lines()
        .find_map(|line| line.split_once("native-static-libs:").map(|(_, libs)| libs))
        .ok_or_else(|| format!("rustc printed no `native-static-libs` note:\n{stderr}"))?;
    let mut libs = Vec::new();
    let mut words = line.split_whitespace();
    while let Some(word) = words.next() {
        if word == "-framework" {
            libs.push(format!("framework={}", words.next().unwrap_or("")));
        } else if let Some(name) = word.strip_prefix("-l") {
            libs.push(name.to_owned());
        } else {
            libs.push(word.to_owned());
        }
    }
    Ok(libs)
}

/// The deployment target the workspace's builds use: the
/// `MACOSX_DEPLOYMENT_TARGET` of `.cargo/config.toml`'s `[env]`, as
/// `rustc --print deployment-target` reads it back (D-2766).
fn deployment_target(root: &Path) -> Result<String, String> {
    let path = root.join(".cargo/config.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let config: toml::Table =
        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let set = config
        .get("env")
        .and_then(|env| env.get("MACOSX_DEPLOYMENT_TARGET"))
        .and_then(|var| var.get("value").or(Some(var)))
        .and_then(toml::Value::as_str)
        .ok_or_else(|| {
            format!(
                "{} sets no MACOSX_DEPLOYMENT_TARGET in [env]",
                path.display()
            )
        })?;
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let out = Command::new(rustc)
        .args(["--print", "deployment-target"])
        .env("MACOSX_DEPLOYMENT_TARGET", set)
        .output()
        .map_err(|e| format!("cannot run rustc: {e}"))?;
    // `<VARIABLE>=<version>`: `MACOSX_DEPLOYMENT_TARGET=13.3` on macOS.
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .split_once('=')
        .map(|(_, version)| version.to_owned())
        .ok_or_else(|| format!("rustc --print deployment-target printed `{}`", text.trim()))
}

/// The archive `cargo rustc -p cheby_rt_exe` wrote, in the debug
/// profile's directory.
fn default_archive(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root.join("target"), PathBuf::from)
        .join("debug")
        .join(cheby_link::archive::ARCHIVE_FILE)
}

/// Steps 4 and 5 (module documentation): the number of failures.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn stubs(archive: &Path) -> Result<usize, String> {
    use cheby_link::glibc::{self, ImportProblem};

    let mut failures: usize = 0;
    let arch = glibc::Arch::host().ok_or("no architecture of Linux executables")?;
    let bytes = std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let imports =
        glibc::archive_imports(&bytes).map_err(|e| format!("{}: {e}", archive.display()))?;
    let problems = glibc::check_archive(&imports);
    for problem in &problems {
        failures = failures.saturating_add(1);
        let (name, what) = match problem {
            ImportProblem::Missing(name) => (name, "no stub row, start code or linker defines it"),
            ImportProblem::UnlistedWeak(name) => (
                name,
                "a weak import that no stub row defines and UNRESOLVED_WEAK does not list",
            ),
        };
        let host = glibc::host::foreign(name).map_or_else(
            || "the host's glibc does not define it".to_owned(),
            |found| {
                format!(
                    "the host's {} defines it at {}",
                    found.library.soname(arch),
                    found.version.as_deref().unwrap_or("no version")
                )
            },
        );
        println!("FAIL  import {name}: {what}; {host}");
    }
    if problems.is_empty() {
        println!(
            "ok    the {} imports of {} are stubbed, defined by the start code or the linker, or \
             left null",
            imports.len(),
            archive.display()
        );
    }
    let mut bad_rows: usize = 0;
    for row in glibc::STUB_SYMBOLS {
        if let Err(e) = glibc::host::check_row(row, arch) {
            bad_rows = bad_rows.saturating_add(1);
            println!("FAIL  stub row {}: {e}", row.name);
        }
    }
    if bad_rows == 0 {
        println!(
            "ok    the {} stub rows hold on the host's glibc",
            glibc::STUB_SYMBOLS.len()
        );
    }
    let mut bad_names: usize = 0;
    let mut names: usize = 0;
    for (name, function) in glibc::names::functions() {
        names = names.saturating_add(1);
        if let Err(e) = glibc::host::check_function(name, function, arch) {
            bad_names = bad_names.saturating_add(1);
            println!("FAIL  glibc function {e}");
        }
    }
    if bad_names == 0 {
        println!("ok    the {names} listed functions of glibc hold on the host's");
    }
    Ok(failures.saturating_add(bad_rows).saturating_add(bad_names))
}

/// Step 6 (module documentation): the number of names that the host's
/// libraries do not define.
fn macho_stubs(archive: &Path) -> Result<usize, String> {
    use cheby_link::macho;

    let bytes = std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let imports = macho::imports(&[], archive, &bytes).map_err(|e| e.to_string())?;
    let mut failures: usize = 0;
    let system: Vec<&str> = imports
        .iter()
        .map(String::as_str)
        .filter(|name| !macho::ICONV_NAMES.contains(name))
        .collect();
    for (dylib, names) in [
        (macho::LIBSYSTEM, system),
        (macho::LIBICONV, macho::ICONV_NAMES.to_vec()),
    ] {
        // `dlsym` takes a C name, without Mach-O's `_`.
        let c_names: Vec<&str> = names
            .iter()
            .map(|name| name.strip_prefix('_').unwrap_or(name))
            .collect();
        let missing = native_libs::undefined_in(dylib.install_name, &c_names)?;
        for name in &missing {
            println!("FAIL  {} does not define _{name}", dylib.install_name);
        }
        if missing.is_empty() {
            println!(
                "ok    {} defines the {} names of its stub",
                dylib.install_name,
                names.len()
            );
        }
        failures = failures.saturating_add(missing.len());
    }
    Ok(failures)
}

/// No ELF stubs off Linux with glibc: macOS has text stubs (step 6), and
/// Windows has none (D-2473).
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as the version on Linux with glibc, which can fail"
)]
fn stubs(_archive: &Path) -> Result<usize, String> {
    Ok(0)
}
