//! Tests of the link for Windows (D-3163): its line, the names of the
//! objects' files, and the build's error without an `lld`. The links
//! themselves are `cheby build`'s tests, since they need Microsoft's
//! libraries.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::windows::{RESPONSE_FILE, lld_command, object_file, response};

/// A job with no object.
#[cfg(windows)]
fn job(system: &[PathBuf]) -> crate::link::LinkJob<'_> {
    crate::link::LinkJob {
        objects: &[],
        c_objects: &[],
        libraries: &[],
        archive: Path::new("/rt/cheby_rt_exe.lib"),
        system,
        output: Path::new("/out/app.exe"),
        lld: None,
        debug: None,
    }
}

/// The whole line: the driver, the flags, the runtime's own C functions, the
/// output, its PDB, the objects' list, the archive and Microsoft's
/// libraries, each by a relative name. No variable that `lld-link` reads
/// reaches it.
// @decisions: D-3163, D-3158, D-3211, D-3213
#[test]
fn windows_line() {
    let inputs = ["libs/0.cheby_rt_exe.lib", "libs/1.libcmt.lib"].map(PathBuf::from);
    let line = |debug| {
        lld_command(
            Path::new("/bin/lld"),
            Path::new("/objects"),
            OsStr::new("app.exe"),
            &inputs,
            debug,
        )
    };
    let command = line(true);
    let args: Vec<&str> = command
        .get_args()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    assert_eq!(
        args,
        [
            "-flavor",
            "link",
            "/nologo",
            "/nodefaultlib",
            "/Brepro",
            "/subsystem:console",
            "/opt:ref,noicf",
            "/alternatename:arc4random_uniform=cheby_rt_arc4random_uniform",
            "/out:app.exe",
            "/debug",
            "/pdbaltpath:%_PDB%",
            "/pdbsourcepath:.",
            "/pdb:app.pdb",
            "@cb$objects.rsp",
            "libs/0.cheby_rt_exe.lib",
            "libs/1.libcmt.lib",
        ]
    );
    let plain = line(false);
    assert!(
        plain
            .get_args()
            .all(|arg| !arg.to_str().unwrap().contains("debug"))
    );
    assert_eq!(command.get_current_dir(), Some(Path::new("/objects")));
    for var in ["LINK", "_LINK_", "LIB", "LLD_REPRODUCE"] {
        assert!(
            command.get_envs().any(|(k, v)| k == var && v.is_none()),
            "{var}"
        );
    }
}

/// An object's file name holds no character that Windows refuses, is no
/// device's, and differs from every other in any case.
// @decisions: D-3163
#[test]
fn windows_object_files() {
    let modules = [
        "aux",
        "std::io",
        "https://host/Repo::a",
        "https://host/repo::a",
    ];
    let names: Vec<String> = modules
        .iter()
        .enumerate()
        .map(|(index, module)| object_file(index, module))
        .collect();
    assert_eq!(
        names,
        [
            "0.aux.obj",
            "1.std%%io.obj",
            "2.https%%%host%Repo%%a.obj",
            "3.https%%%host%repo%%a.obj",
        ]
    );
    assert_eq!(response(&names[..2]), "0.aux.obj\n1.std%%io.obj\n");
    assert!(!RESPONSE_FILE.contains([':', '/', '\\']));
}

/// Windows has no other linker, so a build without an `lld` says how to
/// name one.
#[cfg(windows)]
#[test]
fn windows_needs_an_lld() {
    let error = crate::link::link(&job(&[])).unwrap_err();
    assert!(error.is_tool_error());
    assert_eq!(
        error.to_string(),
        "`cheby build` links with `lld`, but this `cheby` holds none, and `lld-link.exe` is not in \
         PATH; CHEBY_LLD can name one, such as the `rust-lld` of a Rust toolchain"
    );
}
