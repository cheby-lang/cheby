//! Tests `linker_*` of the linker's lookup and of the embedded `lld`
//! (D-2599, D-2601, D-3180), and of the line that links with one.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::LinkError;
#[cfg(target_os = "linux")]
use crate::link::LinkJob;
use crate::linker::{Embedded, Flavor, lld_on_path, named_lld};

/// `printf 'an lld that is not one\n' | zstd -19 --check`: one frame
/// with a raw block and a content checksum.
const FRAME: [u8; 36] = [
    0x28, 0xb5, 0x2f, 0xfd, 0x04, 0x68, 0xb9, 0x00, 0x00, 0x61, 0x6e, 0x20, 0x6c, 0x6c, 0x64, 0x20,
    0x74, 0x68, 0x61, 0x74, 0x20, 0x69, 0x73, 0x20, 0x6e, 0x6f, 0x74, 0x20, 0x6f, 0x6e, 0x65, 0x0a,
    0x00, 0x14, 0x20, 0xa7,
];

/// What [`FRAME`] holds.
const CONTENT: &[u8] = b"an lld that is not one\n";

/// A fresh directory, deleted with everything in it when dropped.
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cheby-linker-test-{}-{n}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Each flavor has lld's option value and the name lld is run under.
#[test]
fn linker_flavor_names() {
    assert_eq!(Flavor::Elf.option(), "gnu");
    assert_eq!(Flavor::MachO.option(), "darwin");
    assert_eq!(Flavor::Coff.option(), "link");
    assert_eq!(Flavor::Elf.program(), "ld.lld");
    assert_eq!(Flavor::MachO.program(), "ld64.lld");
    assert_eq!(Flavor::Coff.program(), "lld-link");
    let host = Flavor::host();
    assert_eq!(
        host.file_name(),
        format!("{}{}", host.program(), std::env::consts::EXE_SUFFIX)
    );
    let flavor = crate::linker::command(Path::new("/opt/lld"), Flavor::Elf);
    let args: Vec<_> = flavor.get_args().collect();
    assert_eq!(args, ["-flavor", "gnu"]);
}

/// The embedded `lld` decompresses to its recorded length, and a damaged
/// frame or a wrong length is an error, never other bytes (D-2599).
#[test]
fn linker_embedded_decompresses_and_checks() {
    let good = Embedded {
        hash: "00000000000000000000000000000000",
        len: u64::try_from(CONTENT.len()).unwrap(),
        zstd: &FRAME,
    };
    assert_eq!(good.decompress().unwrap(), CONTENT);

    let mut damaged = FRAME;
    // A byte of the content: the checksum no longer matches.
    damaged[12] ^= 1;
    let damaged: &'static [u8] = Vec::leak(damaged.to_vec());
    let err = Embedded {
        zstd: damaged,
        ..good
    }
    .decompress()
    .unwrap_err();
    assert!(matches!(err, LinkError::BadEmbeddedLld(_)), "{err:?}");
    assert!(err.is_tool_error());

    let err = Embedded { len: 7, ..good }.decompress().unwrap_err();
    assert!(matches!(err, LinkError::BadEmbeddedLld(_)), "{err:?}");
    let err = Embedded {
        zstd: &FRAME[..20],
        ..good
    }
    .decompress()
    .unwrap_err();
    assert!(matches!(err, LinkError::BadEmbeddedLld(_)), "{err:?}");
}

/// `CHEBY_LLD`: unset and empty name nothing, a relative path and a
/// missing file are tool errors, and a file of any name is taken
/// (D-2601).
#[test]
fn linker_named_lld() {
    let dir = TestDir::new("named");
    assert!(named_lld(None).unwrap().is_none());
    assert!(
        named_lld(Some(OsString::new().as_os_str()))
            .unwrap()
            .is_none()
    );
    let err = named_lld(Some("bin/ld.lld".as_ref())).unwrap_err();
    assert!(matches!(err, LinkError::RelativeLldVar(_)), "{err:?}");
    assert!(err.to_string().contains("CHEBY_LLD"), "{err}");
    let missing = dir.path().join("rust-lld");
    let err = named_lld(Some(missing.as_os_str())).unwrap_err();
    assert!(matches!(err, LinkError::MissingLld(_)), "{err:?}");
    std::fs::write(&missing, b"").unwrap();
    assert_eq!(named_lld(Some(missing.as_os_str())).unwrap(), Some(missing));
}

/// `PATH` is searched for the flavor's name in order, relative entries
/// skipped, and a directory of that name is not a match (D-2601).
#[test]
fn linker_lld_on_path() {
    let dir = TestDir::new("path");
    let (a, b, c) = (
        dir.path().join("a"),
        dir.path().join("b"),
        dir.path().join("c"),
    );
    for d in [&a, &b, &c] {
        std::fs::create_dir(d).unwrap();
    }
    let name = Flavor::Elf.file_name();
    std::fs::create_dir(a.join(&name)).unwrap();
    std::fs::write(b.join(&name), b"").unwrap();
    std::fs::write(c.join(&name), b"").unwrap();
    let path =
        std::env::join_paths([PathBuf::from("relative"), PathBuf::new(), a, b.clone(), c]).unwrap();
    assert_eq!(lld_on_path(Some(&path), Flavor::Elf), Some(b.join(&name)));
    assert_eq!(lld_on_path(Some(&path), Flavor::MachO), None);
    assert_eq!(lld_on_path(None, Flavor::Elf), None);
}

/// The toolchain that built this test has a `rust-lld`, which the build
/// script names for a build without the feature `bundled-linker`.
// @decisions: D-3180
#[test]
fn linker_toolchain_lld() {
    let lld = crate::linker::toolchain_lld().unwrap();
    assert!(lld.is_absolute() && lld.is_file(), "{}", lld.display());
    let version = crate::linker::command(&lld, Flavor::Elf)
        .arg("--version")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("LLD "));
}

/// A PDB holds one name of `lld` on every host: the one that `lld-link` is
/// started with, or on Windows the name of its file.
// @decisions: D-3254
#[test]
fn linker_name_in_a_pdb() {
    use crate::linker::{COFF_NAME, nameless_command};

    let lld = crate::linker::toolchain_lld().unwrap();
    let version = nameless_command(&lld).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("LLD "));
    if cfg!(windows) {
        assert_eq!(lld.file_name().unwrap(), COFF_NAME);
        assert_eq!(Flavor::host().file_name(), COFF_NAME);
    }
}

/// The program of `link_program_imports_runtime_id`, linked with `lld`:
/// a stub runtime archive whose `cheby_rt_main` returns 7. With
/// `libraries`, the system's libraries take the stubs' place (D-3181).
#[cfg(target_os = "linux")]
#[expect(
    clippy::panic_in_result_fn,
    reason = "a test helper: the stub's own build failing is the test's failure"
)]
fn link_stub_program(dir: &Path, lld: &Path, libraries: &[String]) -> Result<PathBuf, LinkError> {
    use cheby_runtime::abi;

    let mut c = String::from(
        "int cheby_rt_main(int argc, char **argv, const void *image) {\n\
         (void)argc; (void)argv; return image ? 7 : 1; }\n",
    );
    c.push_str("const unsigned char ");
    c.push_str(abi::sym::RUNTIME_ID_SYMBOL);
    c.push_str("[16] = {0};\n");
    std::fs::write(dir.join("stub.c"), c).unwrap();
    let ok = |cmd: &mut std::process::Command| {
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{cmd:?}: {out:?}");
    };
    ok(std::process::Command::new("cc")
        .current_dir(dir)
        .args(["-c", "-fPIC", "-o", "stub.o", "stub.c"]));
    ok(std::process::Command::new("ar")
        .current_dir(dir)
        .args(["crs", "libstub.a", "stub.o"]));
    let isa = cheby_codegen_clif::isa::host_isa().unwrap();
    let no_records: Vec<String> = Vec::new();
    let spec = crate::program_tests::spec(&no_records);
    let object = crate::program::program_object(isa, &spec, &crate::program_tests::entries(&[0]))?;
    let objects = vec![("cb$program".to_owned(), object)];
    let output = dir.join("prog");
    crate::link::link(&LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries,
        archive: &dir.join("libstub.a"),
        system: &[],
        output: &output,
        lld,
        debug: None,
    })?;
    Ok(output)
}

/// `lld` links the program with the stubs, and with the system's libraries
/// for a package with `libraries`, and the executable says that lld wrote it
/// (D-2601), and nothing of where that lld came from (D-3247). No object of the C compiler, such as `crti.o` with its
/// `.init`, is in either. A library that nothing names stays a dependency
/// when the package lists it (D-3181).
// @decisions: D-3181, D-3247
#[test]
#[cfg(target_os = "linux")]
fn linker_links_with_rust_lld() {
    use ::object::{Object as _, ObjectSection as _};

    let lld = crate::macho_tests::rust_lld();
    for libraries in [vec!["m".to_owned()], Vec::new()] {
        let dir = TestDir::new("rust-lld");
        let output = link_stub_program(dir.path(), &lld, &libraries).unwrap();
        let status = std::process::Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(7));
        let exe = std::fs::read(&output).unwrap();
        let file = ::object::File::parse(&*exe).unwrap();
        let comment = file.section_by_name(".comment").unwrap();
        let text = String::from_utf8_lossy(comment.data().unwrap()).into_owned();
        assert!(
            text.split('\0').any(|line| line == "Linker: LLD"),
            "{text:?}"
        );
        assert!(file.section_by_name(".init").is_none());
        let strings = file.section_by_name(".dynstr").unwrap();
        let named = strings
            .data()
            .unwrap()
            .windows(9)
            .any(|w| w == b"libm.so.6");
        assert_eq!(named, !libraries.is_empty());
    }
}

/// Nothing else links, so a `cheby` that finds no `lld` says how to name
/// one (D-2474, D-3180).
// @decisions: D-3180
#[test]
fn linker_none_is_a_tool_error() {
    let error = LinkError::NoLinker;
    assert!(error.is_tool_error());
    let name = Flavor::host().file_name();
    assert_eq!(
        error.to_string(),
        format!(
            "`cheby build` links with `lld`, but this `cheby` holds none, and `{name}` is not in \
             PATH; CHEBY_LLD can name one, such as the `rust-lld` of a Rust toolchain"
        )
    );
}
