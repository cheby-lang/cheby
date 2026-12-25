//! Tests of the link for Windows (D-3163): its line, the names of the
//! objects' files, and the names that libraries define. The links
//! themselves are `cheby build`'s tests, since they need Microsoft's
//! libraries.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::windows::{RESPONSE_FILE, library_names, lld_command, object_file, response};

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
            "/natvis:cheby.natvis",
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

/// The names of libraries are those of their symbol indexes, whichever
/// library has one (D-3185), and a file that is no archive is a tool error.
// @decisions: D-3185
#[test]
fn windows_library_names() {
    let dir = std::env::temp_dir().join(format!("cheby-windows-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let library = |file: &str, names: &[&str]| {
        let path = dir.join(file);
        let bytes = crate::macho_tests::gnu_archive(&[("a.obj", b"object", names)]);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let files = [
        library("one.lib", &["labs", "__imp_labs"]),
        library("two.lib", &["Beep"]),
    ];
    let names: Vec<String> = library_names(&files).unwrap().into_iter().collect();
    assert_eq!(names, ["Beep", "__imp_labs", "labs"]);
    let text = dir.join("text.lib");
    std::fs::write(&text, "no archive").unwrap();
    let error = library_names(&[text]).unwrap_err();
    assert!(matches!(error, crate::LinkError::BadArchive { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}
