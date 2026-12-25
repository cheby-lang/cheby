//! Tests `msvc_*` of the lines for `clang-cl` and `cl` and of what is read
//! from them ([`crate::msvc`]). They run no compiler, so they run on every
//! host.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cc::CompileJob;
use crate::msvc::{self, Tool};

/// The arguments of `cmd`.
fn args(cmd: &Command) -> Vec<String> {
    cmd.get_args()
        .map(|arg| arg.to_str().unwrap().to_owned())
        .collect()
}

fn job() -> CompileJob<'static> {
    CompileJob {
        root: Path::new("/pkg"),
        source: "src/app.c",
        header_dir: Path::new("/hdr"),
    }
}

/// The compile's line of each compiler: one object for both uses, with no
/// path of the machine in it.
// @decisions: D-3166
#[test]
fn msvc_compile_lines() {
    let line = |compiler: &str| {
        let compiler = Path::new(compiler);
        let object = Path::new("/out/app.o");
        let cmd = msvc::compile_command(compiler, &job(), object, Path::new("/out/app.d"));
        assert_eq!(cmd.get_program(), compiler);
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/pkg")));
        for var in msvc::REMOVED_VARS {
            assert!(cmd.get_envs().any(|env| env == (OsStr::new(var), None)));
        }
        args(&cmd).join(" ")
    };
    let flags = "/nologo /c /TC /std:c17 /utf-8 /O2 /MT /Zl /Brepro";
    assert_eq!(
        line("/llvm/clang-cl.exe"),
        format!(
            "{flags} /clang:-ffile-prefix-map=/pkg=. /clang:-ffile-prefix-map=/hdr=cheby \
             /clang:-MD /clang:-MF /clang:/out/app.d /I/hdr /Fo/out/app.o src/app.c"
        )
    );
    assert_eq!(
        line("/vc/cl.exe"),
        format!(
            "{flags} /experimental:deterministic /pathmap:/out=object /pathmap:/pkg=. \
             /pathmap:/hdr=cheby /sourceDependencies /out/app.d /I/hdr /Fo/out/app.o src/app.c"
        )
    );
}

/// The files that `cl` read, from its JSON: absolute paths only, escapes
/// undone.
// @decisions: D-3166
#[test]
fn msvc_source_dependencies() {
    let json = "\u{feff}{\n  \"Version\": \"1.2\",\n  \"Data\": {\n\
                \"Source\": \"c:\\\\pkg\\\\src\\\\app.c\",\n\"ProvidedModule\": \"\",\n\
                \"Includes\": [\"c:\\\\pkg\\\\src\\\\\\u0444.h\", \
                \"\\\\\\\\host\\\\share\\\\x.h\"]\n}}";
    assert_eq!(
        msvc::dependencies(Path::new("cl.exe"), json),
        [r"c:\pkg\src\app.c", r"c:\pkg\src\ф.h", r"\\host\share\x.h"]
    );
    assert_eq!(
        msvc::dependencies(
            Path::new("clang-cl.exe"),
            "app.o: src/app.c \\\n  src/ffi.h\n"
        ),
        ["src/app.c", "src/ffi.h"]
    );
}

/// `clang-cl` comes first wherever it stands in `PATH`; a library is a file
/// of a directory of `LIB`; `c` and `m` are none.
// @decisions: D-3166
#[test]
fn msvc_finds_compilers_and_libraries() {
    let dir = std::env::temp_dir().join(format!("cheby-msvc-test-{}", std::process::id()));
    let (one, two) = (dir.join("one"), dir.join("two"));
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&two).unwrap();
    for file in [
        one.join("cl.exe"),
        one.join("libpng.lib"),
        two.join("png.lib"),
        two.join("z.lib"),
    ] {
        std::fs::write(file, b"").unwrap();
    }
    let path = std::env::join_paths([&one, &two]).unwrap();
    assert_eq!(msvc::find(&path), Some(one.join("cl.exe")));
    std::fs::write(two.join("clang-cl.exe"), b"").unwrap();
    assert_eq!(msvc::find(&path), Some(two.join("clang-cl.exe")));
    assert_eq!(msvc::find(OsStr::new("")), None);
    assert_eq!(Tool::of(&two.join("clang-cl.exe")), Tool::ClangCl);
    assert_eq!(Tool::of(&one.join("cl.exe")), Tool::Cl);

    let names = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    assert_eq!(
        msvc::library_files(&names(&["z", "m", "png", "c"]), &path),
        Ok(vec![two.join("z.lib"), one.join("libpng.lib")])
    );
    assert_eq!(
        msvc::library_files(&names(&["gone"]), &path),
        Err(
            "cannot find the library `gone` of `[native]`: no directory in the variable LIB has \
             `gone.lib` or `libgone.lib`"
                .to_owned()
        )
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The DLL's line and its list of exports.
// @decisions: D-3167
#[test]
fn msvc_dll_line() {
    let line = |compiler: &str| {
        let cmd = msvc::dll_command(
            Path::new(compiler),
            Path::new("/out"),
            &["forwarder.o".to_owned(), "native0.o".to_owned()],
            &[PathBuf::from("/sdk/winmm.lib")],
            "exports.def",
            "app.dll",
        );
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/out")));
        format!(
            "{} {}",
            cmd.get_program().to_str().unwrap(),
            args(&cmd).join(" ")
        )
    };
    let rest = "/dll /Brepro /nodefaultlib /noimplib /noexp /incremental:no /def:exports.def \
                /out:app.dll /sdk/winmm.lib msvcrt.lib vcruntime.lib ucrt.lib kernel32.lib \
                oldnames.lib";
    assert_eq!(
        line("/llvm/clang-cl.exe"),
        format!("/llvm/clang-cl.exe /nologo /LD forwarder.o native0.o /link {rest}")
    );
    let linked = line("/vc/cl.exe").replace('\\', "/");
    assert_eq!(
        linked,
        format!("/vc/link.exe /nologo forwarder.o native0.o {rest}")
    );
    let names = BTreeMap::from([("app_twice".to_owned(), false), ("app_x".to_owned(), true)]);
    assert_eq!(
        msvc::exports_file(&names),
        "EXPORTS\n  app_twice\n  app_x DATA\n"
    );
}
