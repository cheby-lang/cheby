//! Tests `linker_*` of the linker's lookup and of the embedded `lld`
//! (D-2599, D-2601), and of the `cc` line that links with an `lld`
//! (D-2602).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::LinkError;
use crate::link::{LinkHost, LinkJob, command};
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

/// With an `lld`, the `cc` line has `-B lld/`, and on macOS
/// `-fuse-ld=lld`, after the platform's flags and no path of the `lld`
/// itself; without one it is D-1112's line (D-2602).
// @decisions: D-1112
#[test]
fn linker_cc_line_names_lld_by_directory() {
    let objects = vec![("app".to_owned(), Vec::new())];
    let names = vec!["app.o".to_owned()];
    for host in [LinkHost::Linux, LinkHost::MacOs] {
        let mut job = LinkJob {
            objects: &objects,
            c_objects: &[],
            libraries: &[],
            archive: Path::new("/archive/libcheby_rt_exe.a"),
            system: &[],
            output: Path::new("/out/app"),
            lld: None,
            debug: None,
        };
        let plain: Vec<_> = command(
            host,
            &job,
            Path::new("/objects"),
            Path::new("/s/app"),
            &names,
        )
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        assert!(!plain.iter().any(|a| a.contains("lld")), "{plain:?}");
        job.lld = Some(Path::new("/cache/v1/linker/abc/ld.lld"));
        let with: Vec<_> = command(
            host,
            &job,
            Path::new("/objects"),
            Path::new("/s/app"),
            &names,
        )
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
        let flags = crate::link::flags_for(host);
        let lld: &[&str] = match host {
            LinkHost::Linux => &["-Blld/"],
            LinkHost::MacOs => &["-Blld/", "-fuse-ld=lld"],
        };
        assert_eq!(with[..flags.len()], flags[..]);
        assert_eq!(with[flags.len()..flags.len() + lld.len()], *lld);
        assert!(!with.iter().any(|a| a.contains("/cache/")), "{with:?}");
        assert_eq!(with.len(), plain.len() + lld.len());
    }
}

/// The program of `link_program_imports_runtime_id`, linked with `lld`:
/// a stub runtime archive whose `cheby_rt_main` returns 7. With
/// `libraries`, `cc` links it, running `lld` (D-2602); without, `lld`
/// links it alone (D-2759).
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
        lld: Some(lld),
        debug: None,
    })?;
    Ok(output)
}

/// `cc` runs the `lld` it is given, as `ld` in `-B`'s directory: a
/// stand-in that records its name and runs the system's `ld` links the
/// program (D-2602). A package's `libraries` keep the link on `cc`
/// (D-2759).
#[test]
#[cfg(target_os = "linux")]
fn linker_cc_runs_the_given_lld() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestDir::new("stand-in");
    let marker = dir.path().join("ran");
    let stand_in = dir.path().join("my-linker");
    std::fs::write(
        &stand_in,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$0\" > '{}'\nexec ld \"$@\"\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = link_stub_program(dir.path(), &stand_in, &["m".to_owned()]).unwrap();
    let ran = std::fs::read_to_string(&marker).unwrap();
    assert_eq!(ran.trim_end(), "lld/ld", "cc ran the link in its directory");
    let status = std::process::Command::new(&output).status().unwrap();
    assert_eq!(status.code(), Some(7));
}

/// The toolchain's `rust-lld`, the one lld at hand on every machine that
/// builds `cheby`, links the program with D-1112's flags, through `cc`
/// for a package with `libraries` and alone without (D-2759), and the
/// executable says that lld wrote it (D-2601, D-2602).
#[test]
#[cfg(target_os = "linux")]
fn linker_cc_links_with_rust_lld() {
    use ::object::{Object as _, ObjectSection as _};

    let libdir = std::process::Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    assert!(libdir.status.success(), "{libdir:?}");
    let libdir = PathBuf::from(String::from_utf8(libdir.stdout).unwrap().trim());
    let lld = libdir.parent().unwrap().join("bin/rust-lld");
    assert!(lld.is_file(), "{}", lld.display());
    for libraries in [vec!["m".to_owned()], Vec::new()] {
        let dir = TestDir::new("rust-lld");
        let output = link_stub_program(dir.path(), &lld, &libraries).unwrap();
        let status = std::process::Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(7));
        let exe = std::fs::read(&output).unwrap();
        let file = ::object::File::parse(&*exe).unwrap();
        let comment = file.section_by_name(".comment").unwrap();
        let text = String::from_utf8_lossy(comment.data().unwrap()).into_owned();
        assert!(text.contains("Linker: LLD"), "{text:?}");
        // Only `cc`'s line brings glibc's `crti.o`, with its `.init`.
        assert_eq!(
            file.section_by_name(".init").is_some(),
            !libraries.is_empty()
        );
    }
}
