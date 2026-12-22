//! Tests `macho_*` of macOS links with `ld64.lld` alone (D-2792 to
//! D-2797): the text stubs and their split, the names a link imports,
//! the line, and, wherever the toolchain's `rust-lld` runs, a program of
//! hand-assembled arm64 objects and a runtime archive linked into a
//! Mach-O executable and read back with `object`: its libraries, its
//! minimum macOS, the same bytes from two directories, the ad-hoc
//! signature against the layout `codesign` reads, with every page's
//! SHA-256, and `LC_UUID` against lld's derivation. On macOS on arm64
//! the executable also runs.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "test offsets on small, known values"
)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the load commands it checks"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use ::object::macho::{self, MachHeader64};
use ::object::read::macho::{LoadCommandVariant, MachHeader as _, Nlist as _};
use ::object::write::{Mangling, Object, Relocation, StandardSection, Symbol, SymbolSection};
use ::object::{
    Architecture, BinaryFormat, Endianness, RelocationFlags, SymbolFlags, SymbolKind, SymbolScope,
};

use crate::link::{self, LinkJob, LldLine};
use crate::macho::{
    ICONV_NAMES, LIBICONV, LIBSYSTEM, STUB_VERSION, imports, is_linker_defined, lld_flags, stubs,
    tbd,
};
use crate::native_libs;

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// A fresh directory for one test, removed when dropped.
pub(crate) struct TestDir(PathBuf);

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
impl TestDir {
    pub(crate) fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cheby-macho-test-{}-{n}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A stub is TAPI version 4 for arm64 macOS, with the install name, the
/// versions and the names quoted, in their order (D-2793).
// @decisions: D-2793
#[test]
fn macho_tbd_is_pinned() {
    assert_eq!(
        tbd(&LIBSYSTEM, &["_puts", "_it's"]),
        "--- !tapi-tbd\n\
         tbd-version: 4\n\
         targets: [ arm64-macos ]\n\
         install-name: '/usr/lib/libSystem.B.dylib'\n\
         current-version: 1.0.0\n\
         compatibility-version: 1.0.0\n\
         exports:\n\
         \x20 - targets: [ arm64-macos ]\n\
         \x20   symbols:\n\
         \x20     - '_puts'\n\
         \x20     - '_it''s'\n\
         ...\n"
    );
    assert_eq!(
        tbd(&LIBICONV, &[]),
        "--- !tapi-tbd\n\
         tbd-version: 4\n\
         targets: [ arm64-macos ]\n\
         install-name: '/usr/lib/libiconv.2.dylib'\n\
         current-version: 1.0.0\n\
         compatibility-version: 1.0.0\n\
         ...\n"
    );
    assert_eq!(STUB_VERSION, "1.0.0");
}

/// `libSystem`'s stub is always written, and libiconv's only for a name
/// of its interface, which leaves `libSystem`'s (D-2793, D-2794).
#[test]
fn macho_stubs_split_libiconv() {
    let set = |names: &[&str]| -> BTreeSet<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    };
    let plain = stubs(&set(&["_malloc", "_write"]));
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].0, "libSystem.tbd");
    assert_eq!(plain[0].1, tbd(&LIBSYSTEM, &["_malloc", "_write"]));
    assert_eq!(stubs(&set(&[]))[0].1, tbd(&LIBSYSTEM, &[]));
    let both = stubs(&set(&["_iconv_open", "_malloc", "_iconv"]));
    assert_eq!(
        both,
        [
            ("libSystem.tbd", tbd(&LIBSYSTEM, &["_malloc"])),
            ("libiconv.tbd", tbd(&LIBICONV, &["_iconv", "_iconv_open"])),
        ]
    );
    let mut sorted = ICONV_NAMES;
    sorted.sort_unstable();
    assert_eq!(sorted, ICONV_NAMES);
    assert!(ICONV_NAMES.iter().all(|name| name.starts_with("_iconv")));
}

/// The stubs name the libraries of D-1113's macOS list, and the line has
/// its minimum macOS, D-2766's 13.3, as the SDK version too (D-2792).
// @decisions: D-2792
#[test]
fn macho_line_is_spelled() {
    for dylib in [LIBSYSTEM, LIBICONV] {
        assert!(
            native_libs::MACOS
                .iter()
                .any(|lib| lib.file == dylib.install_name),
            "{dylib:?}"
        );
    }
    assert_eq!(native_libs::MACOS_MIN_VERSION, "13.3");
    let objects = vec![("app".to_owned(), Vec::new())];
    let lld = Path::new("/cache/v1/linker/0/ld64.lld");
    let job = LinkJob {
        objects: &objects,
        c_objects: &[],
        libraries: &[],
        archive: Path::new("/rt/libcheby_rt_exe.a"),
        output: Path::new("/out/app"),
        lld: Some(lld),
        debug: None,
    };
    let names = vec!["app.o".to_owned(), "cb$program.o".to_owned()];
    let stubs = vec!["stubs/libSystem.tbd".to_owned()];
    let cmd = crate::macho::lld_command(
        lld,
        &job,
        Path::new("/objects"),
        Path::new("/out/.cheby-link-1-0/app"),
        &names,
        &stubs,
    );
    assert_eq!(cmd.get_program(), lld.as_os_str());
    assert_eq!(cmd.get_current_dir(), Some(Path::new("/objects")));
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let mut expected: Vec<String> = ["-flavor", "darwin"].map(str::to_owned).to_vec();
    expected.extend(lld_flags());
    expected.extend(
        [
            "-map",
            "cb$map",
            "-o",
            "/out/.cheby-link-1-0/app",
            "app.o",
            "cb$program.o",
            "/rt/libcheby_rt_exe.a",
            "stubs/libSystem.tbd",
        ]
        .map(str::to_owned),
    );
    assert_eq!(args, expected);
    assert_eq!(
        lld_flags(),
        [
            "-arch",
            "arm64",
            "-platform_version",
            "macos",
            "13.3",
            "13.3",
            "-dead_strip",
            "-dead_strip_dylibs",
            "-S",
            "-fixup_chains",
            "-adhoc_codesign",
        ]
    );
    for var in ["LLD_REPRODUCE", "ZERO_AR_DATE"] {
        assert!(
            cmd.get_envs().any(|(k, v)| k == var && v.is_none()),
            "{var} is removed"
        );
    }
}

/// The host's line without `cc` is macOS's on macOS on arm64 (D-2796),
/// and a link with `[native]` code keeps `cc`.
// @decisions: D-2796
#[test]
fn macho_line_is_chosen_on_macos() {
    fn job<'a>(objects: &'a [(String, Vec<u8>)], libraries: &'a [String]) -> LinkJob<'a> {
        LinkJob {
            objects,
            c_objects: &[],
            libraries,
            archive: Path::new("/rt/libcheby_rt_exe.a"),
            output: Path::new("/out/app"),
            lld: Some(Path::new("/cache/v1/linker/0/ld64.lld")),
            debug: None,
        }
    }
    let objects = vec![("app".to_owned(), Vec::new())];
    let libraries = vec!["sqlite3".to_owned()];
    let macos = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    assert_eq!(LldLine::host() == Some(LldLine::MachO), macos);
    if macos && link::SANITIZER_RUNTIME.is_none() {
        assert_eq!(link::without_cc(&job(&objects, &[])), Some(LldLine::MachO));
    }
    assert_eq!(link::without_cc(&job(&objects, &libraries)), None);
}

/// The names a link imports: what the objects and the archive's members
/// import and none of them defines, without the bounds of sections and
/// the names `lld` defines (D-2793).
#[test]
fn macho_imports_are_the_links_own() {
    let archive = test_archive();
    let objects = vec![("app".to_owned(), main_object(true))];
    let found = imports(&objects, Path::new("/rt/libtest.a"), &archive).unwrap();
    let names: Vec<&str> = found.iter().map(String::as_str).collect();
    assert_eq!(names, ["_getpid", "_iconv_open", "_iconvlist", "_puts"]);
    assert!(is_linker_defined("section$start$__DATA$cb_fns"));
    assert!(is_linker_defined("segment$end$__TEXT"));
    assert!(is_linker_defined("__mh_execute_header"));
    assert!(!is_linker_defined("_section"));
    let empty = imports(&[], Path::new("/rt/empty.a"), b"!<arch>\n").unwrap();
    assert!(empty.is_empty());
    let bad = imports(&[], Path::new("/rt/bad.a"), b"not an archive");
    assert!(
        matches!(bad, Err(crate::LinkError::BadArchive { .. })),
        "{bad:?}"
    );
}

/// SHA-256 itself, against FIPS 180-2's examples.
#[test]
fn macho_sha256_known_answers() {
    let hex = |bytes: [u8; 32]| -> String {
        use std::fmt::Write as _;
        bytes.iter().fold(String::new(), |mut text, b| {
            write!(text, "{b:02x}").unwrap();
            text
        })
    };
    assert_eq!(
        hex(sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex(sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

/// `rust-lld` links the hand-assembled program and the archive on
/// D-2792's line with the stubs of D-2793 (D-2796): an arm64 executable
/// for macOS 13.3 that loads `libSystem`, and libiconv only when it
/// calls it, whose imports bind to their library by ordinal, with the
/// same bytes from another directory (D-934), an ad-hoc signature of
/// `codesign`'s layout with every page's SHA-256, and lld's `LC_UUID`,
/// which the basename changes (D-2795). On macOS on arm64 it runs.
// @decisions: D-2795
#[test]
#[cfg(unix)]
fn macho_lld_links_without_xcode() {
    let lld = rust_lld();
    let dir = TestDir::new("lld");
    let archive = dir.path().join("libtest.a");
    std::fs::write(&archive, test_archive()).unwrap();
    for iconv in [true, false] {
        let objects = vec![("app".to_owned(), main_object(iconv))];
        let link_into = |sub: &str, name: &str| -> Vec<u8> {
            let out = dir.path().join(sub);
            std::fs::create_dir_all(&out).unwrap();
            let output = out.join(name);
            let job = LinkJob {
                objects: &objects,
                c_objects: &[],
                libraries: &[],
                archive: &archive,
                output: &output,
                lld: Some(&lld),
                debug: None,
            };
            link::link_with(&job, Some((LldLine::MachO, lld.as_path()))).unwrap();
            std::fs::read(&output).unwrap()
        };
        let exe = link_into("a", "prog");
        assert!(exe == link_into("b/deeper", "prog"), "two links differ");
        let read = read_exe(&exe);
        let mut dylibs = vec![LIBSYSTEM.install_name];
        if iconv {
            dylibs.push(LIBICONV.install_name);
        }
        assert_eq!(read.dylibs, dylibs, "-dead_strip_dylibs keeps what is used");
        assert_eq!(
            read.build_version,
            (macho::PLATFORM_MACOS.0, 0x000d_0300, 0x000d_0300)
        );
        assert!(read.main, "LC_MAIN");
        assert!(read.chained_fixups, "LC_DYLD_CHAINED_FIXUPS");
        assert_eq!(read.imports.get("_puts"), Some(&1));
        assert_eq!(read.imports.get("_getpid"), Some(&1));
        assert_eq!(read.imports.get("_iconv_open"), iconv.then_some(&2));
        assert!(!read.imports.contains_key("_iconvlist"));
        check_signature(&exe, "prog");
        assert_eq!(read.uuid, lld_uuid(&exe, "prog"));
        assert_eq!(read.uuid[6] & 0xf0, 0x30, "an RFC 4122 version 3 UUID");
        let other = link_into("c", "other");
        check_signature(&other, "other");
        assert_ne!(read_exe(&other).uuid, read.uuid, "the basename is an input");
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            let run = std::process::Command::new(dir.path().join("a/prog"))
                .output()
                .unwrap();
            assert_eq!(run.status.code(), Some(42), "{run:?}");
            assert_eq!(String::from_utf8_lossy(&run.stdout), "hello from lld\n");
        }
    }
}

/// The toolchain's `rust-lld`, the one lld at hand on every machine that
/// builds `cheby`, which runs as `ld64.lld` with `-flavor darwin`.
#[cfg(unix)]
pub(crate) fn rust_lld() -> PathBuf {
    let libdir = std::process::Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    assert!(libdir.status.success(), "{libdir:?}");
    let libdir = PathBuf::from(String::from_utf8(libdir.stdout).unwrap().trim());
    let lld = libdir.parent().unwrap().join("bin/rust-lld");
    assert!(lld.is_file(), "{}", lld.display());
    lld
}

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// What [`read_exe`] reads of an executable.
#[derive(Debug, Default)]
struct Exe {
    dylibs: Vec<&'static str>,
    /// `(platform, minos, sdk)` of `LC_BUILD_VERSION`.
    build_version: (u32, u32, u32),
    main: bool,
    chained_fixups: bool,
    uuid: [u8; 16],
    /// Each undefined symbol with its library's ordinal.
    imports: std::collections::BTreeMap<String, u16>,
}

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// The load commands and the imports of a Mach-O executable for arm64.
fn read_exe(exe: &[u8]) -> Exe {
    let endian = Endianness::Little;
    let header = MachHeader64::<Endianness>::parse(exe, 0).unwrap();
    assert_eq!(header.filetype(endian), macho::MH_EXECUTE);
    assert_eq!(header.cputype(endian), macho::CPU_TYPE_ARM64);
    assert_ne!(header.flags(endian).0 & macho::MH_PIE.0, 0, "a PIE");
    let mut out = Exe::default();
    let mut commands = header.load_commands(endian, exe, 0).unwrap();
    while let Some(command) = commands.next().unwrap() {
        match command.variant().unwrap() {
            LoadCommandVariant::Dylib(dylib) => {
                let name = command.string(endian, dylib.dylib.name).unwrap();
                let name = [LIBSYSTEM.install_name, LIBICONV.install_name]
                    .into_iter()
                    .find(|known| known.as_bytes() == name)
                    .unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(name)));
                out.dylibs.push(name);
            }
            LoadCommandVariant::BuildVersion(version, _) => {
                out.build_version = (
                    version.platform.get(endian).0,
                    version.minos.get(endian).0,
                    version.sdk.get(endian).0,
                );
            }
            LoadCommandVariant::EntryPoint(_) => out.main = true,
            LoadCommandVariant::Uuid(uuid) => out.uuid = uuid.uuid,
            LoadCommandVariant::LinkeditData(data)
                if command.cmd() == macho::LC_DYLD_CHAINED_FIXUPS =>
            {
                out.chained_fixups = data.datasize.get(endian) > 0;
            }
            LoadCommandVariant::Symtab(symtab) => {
                let symbols = symtab
                    .symbols::<MachHeader64<Endianness>, _>(endian, exe)
                    .unwrap();
                for symbol in symbols.iter() {
                    if symbol.is_undefined() {
                        let name = symbol.name(endian, symbols.strings()).unwrap();
                        let ordinal = (symbol.n_desc(endian).0 >> 8) & 0xff;
                        out.imports
                            .insert(String::from_utf8_lossy(name).into_owned(), ordinal);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// `(dataoff, datasize)` of `LC_CODE_SIGNATURE`, and `(fileoff, filesize)`
/// of `__TEXT`.
fn signature_and_text(exe: &[u8]) -> ((usize, usize), (u64, u64)) {
    let endian = Endianness::Little;
    let header = MachHeader64::<Endianness>::parse(exe, 0).unwrap();
    let mut commands = header.load_commands(endian, exe, 0).unwrap();
    let (mut signature, mut text) = (None, None);
    while let Some(command) = commands.next().unwrap() {
        match command.variant().unwrap() {
            LoadCommandVariant::LinkeditData(data) if command.cmd() == macho::LC_CODE_SIGNATURE => {
                let at = usize::try_from(data.dataoff.get(endian)).unwrap();
                let size = usize::try_from(data.datasize.get(endian)).unwrap();
                signature = Some((at, size));
            }
            LoadCommandVariant::Segment64(segment, _)
                if segment.segname.starts_with(b"__TEXT\0") =>
            {
                text = Some((segment.fileoff.get(endian), segment.filesize.get(endian)));
            }
            _ => {}
        }
    }
    (signature.unwrap(), text.unwrap())
}

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// A big-endian `u32` of the signature at `at`.
fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// A big-endian `u64` of the signature at `at`.
fn be64(bytes: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(bytes[at..at + 8].try_into().unwrap())
}

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// The fixed part of a `CS_CodeDirectory` of version `0x20400`, which the
/// identifier follows.
const CODE_DIRECTORY_SIZE: usize = 88;

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// The signature of `exe` is the ad-hoc, linker-signed one that
/// `codesign` and the kernel read (D-2795): a superblob at
/// `LC_CODE_SIGNATURE` at the end of the file with one code directory of
/// version `0x20400`, flags `CS_ADHOC | CS_LINKER_SIGNED`, the
/// identifier `name`, no special slots, no team, SHA-256 over 4 KiB
/// pages up to the signature, `__TEXT` as the main binary's executable
/// segment, and each page's hash right.
fn check_signature(exe: &[u8], name: &str) {
    let ((at, size), (text_off, text_size)) = signature_and_text(exe);
    assert_eq!(at % 16, 0, "the signature is aligned");
    assert_eq!(at + size, exe.len(), "the signature ends the file");
    let sig = &exe[at..];
    // CS_SuperBlob: magic, length, count, then one CS_BlobIndex.
    assert_eq!(be32(sig, 0), 0xfade_0cc0, "CSMAGIC_EMBEDDED_SIGNATURE");
    assert_eq!(be32(sig, 4), u32::try_from(size).unwrap());
    assert_eq!(be32(sig, 8), 1, "one blob");
    assert_eq!(be32(sig, 12), 0, "CSSLOT_CODEDIRECTORY");
    let cd = usize::try_from(be32(sig, 16)).unwrap();
    assert_eq!(cd, 24, "the blob headers, aligned to 8");
    let dir = &sig[cd..];
    assert_eq!(be32(dir, 0), 0xfade_0c02, "CSMAGIC_CODEDIRECTORY");
    assert_eq!(usize::try_from(be32(dir, 4)).unwrap(), size - cd);
    assert_eq!(be32(dir, 8), 0x0002_0400, "CS_SUPPORTSEXECSEG");
    assert_eq!(be32(dir, 12), 0x0002_0002, "CS_ADHOC | CS_LINKER_SIGNED");
    let hash_offset = usize::try_from(be32(dir, 16)).unwrap();
    assert_eq!(usize::try_from(be32(dir, 20)).unwrap(), CODE_DIRECTORY_SIZE);
    assert_eq!(be32(dir, 24), 0, "no special slots");
    let slots = usize::try_from(be32(dir, 28)).unwrap();
    assert_eq!(usize::try_from(be32(dir, 32)).unwrap(), at, "codeLimit");
    assert_eq!(dir[36], 32, "hashSize");
    assert_eq!(dir[37], 2, "kSecCodeSignatureHashSHA256");
    assert_eq!(dir[38], 0, "platform");
    assert_eq!(dir[39], 12, "4 KiB pages");
    assert_eq!(be32(dir, 40), 0, "spare2");
    assert_eq!(be32(dir, 44), 0, "scatterOffset");
    assert_eq!(be32(dir, 48), 0, "teamOffset");
    assert_eq!(be32(dir, 52), 0, "spare3");
    assert_eq!(be64(dir, 56), 0, "codeLimit64");
    assert_eq!(be64(dir, 64), text_off, "execSegBase");
    assert_eq!(be64(dir, 72), text_size, "execSegLimit");
    assert_eq!(be64(dir, 80), 1, "CS_EXECSEG_MAIN_BINARY");
    let ident = &dir[CODE_DIRECTORY_SIZE..hash_offset];
    assert_eq!(&ident[..name.len()], name.as_bytes());
    assert!(
        ident[name.len()..].iter().all(|&b| b == 0),
        "the identifier's padding"
    );
    assert_eq!((cd + hash_offset) % 16, 0, "the headers are aligned to 16");
    assert_eq!(slots, at.div_ceil(4096));
    assert_eq!(
        cd + hash_offset + slots * 32,
        size,
        "the hashes end the signature"
    );
    for (page, slot) in exe[..at]
        .chunks(4096)
        .zip(dir[hash_offset..].as_chunks::<32>().0)
    {
        assert_eq!(sha256(page), *slot, "a page's hash");
    }
}

#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "only the test that runs lld, which needs Unix, reads it"
    )
)]
/// lld's `LC_UUID` for `exe` linked as `name` (D-2795): XXH3-64 of each
/// MiB of the file as it was before the UUID and the signature's hashes
/// were written, then of the basename, then XXH3-64 of those hashes in
/// the host's order (little-endian on every host of D-074), placed after
/// `LLD\xa1UU1D` with bytes 3 and 8 swapped, a version 3 UUID.
fn lld_uuid(exe: &[u8], name: &str) -> [u8; 16] {
    use twox_hash::XxHash3_64;
    let ((at, size), _) = signature_and_text(exe);
    let mut image = exe.to_vec();
    let endian = Endianness::Little;
    let header = MachHeader64::<Endianness>::parse(exe, 0).unwrap();
    let mut commands = header.load_commands(endian, exe, 0).unwrap();
    let mut offset = size_of::<MachHeader64<Endianness>>();
    while let Some(command) = commands.next().unwrap() {
        if command.cmd() == macho::LC_UUID {
            image[offset + 8..offset + 24].fill(0);
        }
        offset += usize::try_from(command.cmdsize()).unwrap();
    }
    let sig = &exe[at..];
    let hashes = 24 + usize::try_from(be32(sig, 24 + 16)).unwrap();
    image[at + hashes..at + size].fill(0);
    let mut digests: Vec<u8> = image
        .chunks(1024 * 1024)
        .flat_map(|chunk| XxHash3_64::oneshot(chunk).to_le_bytes())
        .collect();
    digests.extend(XxHash3_64::oneshot(name.as_bytes()).to_le_bytes());
    let digest = XxHash3_64::oneshot(&digests);
    let mut uuid = [0; 16];
    uuid[..8].copy_from_slice(b"LLD\xa1UU1D");
    uuid[8..].copy_from_slice(&digest.to_le_bytes());
    uuid.swap(3, 8);
    uuid
}

/// One relocation of a test object: `(offset, type, PC-relative, target)`.
type Reloc = (u64, macho::RelocationType, bool, &'static str);

/// An arm64 Mach-O object with `text` as `__TEXT,__text`, the global
/// functions `defs` at their offsets, `cstring` as `__TEXT,__cstring`
/// under the local `l_greeting`, and `relocs`, each against a name this
/// object defines or imports.
fn arm64_object(
    text: &[u8],
    defs: &[(&str, u64)],
    cstring: Option<&[u8]>,
    relocs: &[Reloc],
) -> Vec<u8> {
    let mut obj = Object::new(
        BinaryFormat::MachO,
        Architecture::Aarch64,
        Endianness::Little,
    );
    obj.set_mangling(Mangling::None);
    obj.set_subsections_via_symbols();
    let section = obj.section_id(StandardSection::Text);
    obj.append_section_data(section, text, 4);
    let mut symbols = std::collections::BTreeMap::new();
    for &(name, value) in defs {
        let id = obj.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size: 0,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
        symbols.insert(name, id);
    }
    if let Some(bytes) = cstring {
        let strings = obj.section_id(StandardSection::ReadOnlyString);
        let at = obj.append_section_data(strings, bytes, 1);
        let id = obj.add_symbol(Symbol {
            name: b"l_greeting".to_vec(),
            value: at,
            size: 0,
            kind: SymbolKind::Data,
            scope: SymbolScope::Compilation,
            weak: false,
            section: SymbolSection::Section(strings),
            flags: SymbolFlags::None,
        });
        symbols.insert("l_greeting", id);
    }
    for &(offset, r_type, r_pcrel, target) in relocs {
        let symbol = *symbols.entry(target).or_insert_with(|| {
            obj.add_symbol(Symbol {
                name: target.as_bytes().to_vec(),
                value: 0,
                size: 0,
                kind: SymbolKind::Unknown,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            })
        });
        obj.add_relocation(
            section,
            Relocation {
                offset,
                symbol,
                addend: 0,
                flags: RelocationFlags::MachO {
                    r_type,
                    r_pcrel,
                    r_length: 2,
                },
            },
        )
        .unwrap();
    }
    obj.write().unwrap()
}

/// The program's `_main`, assembled once with LLVM's assembler for
/// `arm64-apple-macos13.3`:
///
/// ```text
/// _main:
///   stp x29, x30, [sp, #-16]!
///   mov x29, sp
///   adrp x0, l_greeting@PAGE
///   add x0, x0, l_greeting@PAGEOFF
///   bl _puts
///   adrp x8, _iconv_open@GOTPAGE                    ; nop without iconv
///   ldr x8, [x8, _iconv_open@GOTPAGEOFF]            ; nop without iconv
///   adrp x9, section$start$__DATA$cb_fns@GOTPAGE
///   ldr x9, [x9, section$start$__DATA$cb_fns@GOTPAGEOFF]
///   bl _helper
///   ldp x29, x30, [sp], #16
///   ret
/// ```
///
/// `_helper` comes from the archive and returns 42.
fn main_object(iconv: bool) -> Vec<u8> {
    const NOP: u32 = 0xd503_201f;
    let words: [u32; 12] = [
        0xa9bf_7bfd,
        0x9100_03fd,
        0x9000_0000,
        0x9100_0000,
        0x9400_0000,
        if iconv { 0x9000_0008 } else { NOP },
        if iconv { 0xf940_0108 } else { NOP },
        0x9000_0009,
        0xf940_0129,
        0x9400_0000,
        0xa8c1_7bfd,
        0xd65f_03c0,
    ];
    let text: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut relocs: Vec<Reloc> = vec![
        (8, macho::ARM64_RELOC_PAGE21, true, "l_greeting"),
        (12, macho::ARM64_RELOC_PAGEOFF12, false, "l_greeting"),
        (16, macho::ARM64_RELOC_BRANCH26, true, "_puts"),
        (
            28,
            macho::ARM64_RELOC_GOT_LOAD_PAGE21,
            true,
            "section$start$__DATA$cb_fns",
        ),
        (
            32,
            macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
            false,
            "section$start$__DATA$cb_fns",
        ),
        (36, macho::ARM64_RELOC_BRANCH26, true, "_helper"),
    ];
    if iconv {
        relocs.push((20, macho::ARM64_RELOC_GOT_LOAD_PAGE21, true, "_iconv_open"));
        relocs.push((
            24,
            macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
            false,
            "_iconv_open",
        ));
    }
    arm64_object(&text, &[("_main", 0)], Some(b"hello from lld\0"), &relocs)
}

/// A runtime archive of two members: `h.o`, whose `_helper` calls
/// `_getpid` and returns 42, and `u.o`, whose `_unused` nothing calls
/// and which jumps to `_iconvlist`. GNU's format, with a symbol index,
/// which `lld` reads whatever the objects' format.
pub(crate) fn test_archive() -> Vec<u8> {
    // stp x29, x30, [sp, #-16]!; mov x29, sp; bl _getpid; mov w0, #42;
    // ldp x29, x30, [sp], #16; ret
    let helper: Vec<u8> = [
        0xa9bf_7bfd_u32,
        0x9100_03fd,
        0x9400_0000,
        0x5280_0540,
        0xa8c1_7bfd,
        0xd65f_03c0,
    ]
    .iter()
    .flat_map(|w| w.to_le_bytes())
    .collect();
    let h = arm64_object(
        &helper,
        &[("_helper", 0)],
        None,
        &[(8, macho::ARM64_RELOC_BRANCH26, true, "_getpid")],
    );
    // b _iconvlist
    let u = arm64_object(
        &0x1400_0000_u32.to_le_bytes(),
        &[("_unused", 0)],
        None,
        &[(0, macho::ARM64_RELOC_BRANCH26, true, "_iconvlist")],
    );
    gnu_archive(&[("h.o", &h, &["_helper"]), ("u.o", &u, &["_unused"])])
}

/// A GNU archive of `members`, `(name, bytes, defined names)`, with the
/// symbol index `/` first.
fn gnu_archive(members: &[(&str, &[u8], &[&str])]) -> Vec<u8> {
    fn header(out: &mut Vec<u8>, name: &str, size: usize) {
        let field = |out: &mut Vec<u8>, text: &str, width: usize| {
            out.extend(text.bytes());
            out.extend(std::iter::repeat_n(b' ', width - text.len()));
        };
        field(out, name, 16);
        field(out, "0", 12);
        field(out, "0", 6);
        field(out, "0", 6);
        field(out, "644", 8);
        field(out, &size.to_string(), 10);
        out.extend(b"`\n");
    }
    let count: usize = members.iter().map(|m| m.2.len()).sum();
    let names: Vec<u8> = members
        .iter()
        .flat_map(|m| m.2.iter().flat_map(|s| s.bytes().chain([0])))
        .collect();
    let index_size = 4 + 4 * count + names.len();
    let padded = |size: usize| size + size % 2;
    let mut at = 8 + 60 + padded(index_size);
    let mut offsets = Vec::new();
    for (_, bytes, defined) in members {
        offsets.extend(std::iter::repeat_n(at, defined.len()));
        at += 60 + padded(bytes.len());
    }
    let mut out = b"!<arch>\n".to_vec();
    header(&mut out, "/", index_size);
    out.extend(u32::try_from(count).unwrap().to_be_bytes());
    for offset in offsets {
        out.extend(u32::try_from(offset).unwrap().to_be_bytes());
    }
    out.extend(&names);
    if index_size % 2 == 1 {
        out.push(b'\n');
    }
    for (name, bytes, _) in members {
        header(&mut out, &format!("{name}/"), bytes.len());
        out.extend(*bytes);
        if bytes.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

/// SHA-256's round constants (FIPS 180-4, 4.2.2).
const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// SHA-256 (FIPS 180-4), which the signature's hashes use.
#[expect(
    clippy::many_single_char_names,
    reason = "the working variables have FIPS 180-4's names"
)]
fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bits = u64::try_from(data.len()).unwrap() * 8;
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend(bits.to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut w = [0_u32; 64];
        for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (k, word) in SHA256_K.iter().zip(w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(*k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0; 32];
    for (bytes, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *bytes = word.to_be_bytes();
    }
    out
}
