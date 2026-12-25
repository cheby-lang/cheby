//! Tests of the system's libraries for a link with C code (D-3181): what the
//! C compiler prints, and the arguments made from it.

use std::path::PathBuf;

use crate::host_libs::HostLibs;

/// The arguments as text.
fn text(args: &[std::ffi::OsString]) -> Vec<&str> {
    args.iter().map(|arg| arg.to_str().unwrap()).collect()
}

/// GCC and Clang print the directories on one line, and `LIBRARY_PATH`
/// comes before them. A relative directory is left out.
// @decisions: D-3181
#[test]
#[cfg(unix)]
fn host_libs_search_dirs() {
    use crate::host_libs::search_dirs;

    let printed = "install: /usr/lib/gcc/x/13/\n\
                   programs: =/usr/libexec/gcc/x/13/\n\
                   libraries: =/usr/lib/gcc/x/13/:/lib/x/../lib/:relative\n";
    let paths = |dirs: &[&str]| dirs.iter().map(PathBuf::from).collect::<Vec<_>>();
    assert_eq!(
        search_dirs(printed, None),
        paths(&["/usr/lib/gcc/x/13/", "/lib/x/../lib/"])
    );
    assert_eq!(
        search_dirs(printed, Some("/own/lib:".as_ref())),
        paths(&["/own/lib", "/usr/lib/gcc/x/13/", "/lib/x/../lib/"])
    );
    assert_eq!(search_dirs("no such line\n", None), paths(&[]));
}

/// The package's `libraries` come before the system's and are always
/// needed, and the compiler's functions come last.
// @decisions: D-3181
#[test]
fn host_libs_arguments() {
    let libs = HostLibs {
        dirs: vec![PathBuf::from("/a"), PathBuf::from("/b")],
        builtins: Some(PathBuf::from("/gcc/libgcc.a")),
        sdk: Some(PathBuf::from("/sdk")),
    };
    let libraries = ["sqlite3".to_owned()];
    let elf = libs.elf_args(&libraries);
    let elf = text(&elf);
    assert_eq!(
        elf[..5],
        ["-L/a", "-L/b", "--no-as-needed", "-lsqlite3", "--as-needed"]
    );
    assert_eq!(elf.last(), Some(&"/gcc/libgcc.a"));
    assert_eq!(
        text(&libs.macho_args(&libraries)),
        [
            "-syslibroot",
            "/sdk",
            "-L/a",
            "-L/b",
            "-needed-lsqlite3",
            "-liconv",
            "-lSystem",
            "/gcc/libgcc.a"
        ]
    );
}

/// The host's compiler says where the C library is.
#[test]
#[cfg(unix)]
fn host_libs_of_this_system() {
    let libs = HostLibs::find().unwrap();
    assert!(
        libs.dirs
            .iter()
            .all(|dir| dir.is_absolute() && dir.is_dir())
    );
    if cfg!(target_os = "macos") {
        let sdk = libs.sdk.unwrap();
        assert!(sdk.join("usr/lib/libSystem.tbd").is_file());
    } else {
        assert!(libs.dirs.iter().any(|dir| dir.join("libc.so").is_file()));
        assert!(libs.builtins.is_some_and(|path| path.is_file()));
    }
}
