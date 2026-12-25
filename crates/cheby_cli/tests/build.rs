//! `cheby build` (D-924, D-937): executables of small packages, run and
//! compared with `cheby run` of the same package (D-925, D-926, D-474,
//! D-306, D-1025), user types among them, which the module records carry
//! and the executable's start registers (D-919, D-920), and constants,
//! which the program object carries as images and the start installs
//! (D-979); the runtime archive's tool errors (D-929, D-930); the `lld`
//! that `CHEBY_LLD` names (D-2601); links that never start `cc` (D-2474),
//! nor Xcode's tools on macOS (D-2792);
//! determinism (D-934); and the code of controlled cases, which only an
//! executable that uses `std::property` links (D-2092).
//!
//! Every test links against the runtime archive next to `cheby`
//! (`target/<profile>/libcheby_rt_exe.a`): `cargo build -p cheby_rt_exe`
//! comes first, and a missing or stale archive fails the tests, never
//! skips them (D-929). Every `cheby` gets a fresh `CHEBY_CACHE` of its own
//! (D-1128), and every build writes with `-o` into a
//! temporary directory, so no test writes into the repository.

#![expect(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    reason = "test helpers: a failed setup step fails the test; offsets of a small file"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);

/// How the errors about the runtime archive say to build it (D-1114).
const BUILD_ARCHIVE: &str =
    "build it with `cargo build -p cheby_rt_exe`, with the profile of this `cheby`";

/// The examples' directory, `docs/examples`.
fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples")
}

/// 001, as `docs/examples` has it.
fn example_001() -> PathBuf {
    examples().join("001_hello_world")
}

/// A package `name` in `dir` with `src/main.cheby` holding `main`.
fn package(dir: &Path, name: &str, main: &str) -> PathBuf {
    package_with(dir, name, &[], main)
}

/// [`package`], whose manifest declares `capabilities` (D-2637).
fn package_with(dir: &Path, name: &str, capabilities: &[&str], main: &str) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(root.join("src")).unwrap();
    let names: Vec<String> = capabilities.iter().map(|c| format!("\"{c}\"")).collect();
    let manifest = if names.is_empty() {
        format!("name = \"{name}\"\nversion = \"0.1.0\"\n")
    } else {
        format!(
            "name = \"{name}\"\nversion = \"0.1.0\"\ncapabilities = [{}]\n",
            names.join(", ")
        )
    };
    std::fs::write(root.join("cheby.toml"), manifest).unwrap();
    std::fs::write(root.join("src/main.cheby"), main).unwrap();
    root
}

/// Copies the directory `from` to `to`.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A fresh build cache (D-1128), never a kept one.
fn fresh_cache() -> HarnessCache {
    HarnessCache::create_with("cli-build", None).unwrap()
}

/// `cheby <args>` in `dir` with `cache` and the extra environment `env`.
fn cheby(dir: &Path, args: &[&str], cache: &HarnessCache, env: &[(&str, &str)]) -> RunOutput {
    let mut cmd = Command::new(CHEBY);
    cmd.args(args).current_dir(dir).env("NO_COLOR", "1");
    cache.apply(&mut cmd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// `cheby build -o <exe>` of the package at `root` with a fresh cache.
fn build(root: &Path, exe: &Path) -> RunOutput {
    let cache = fresh_cache();
    cheby(root, &["build", "-o", exe.to_str().unwrap()], &cache, &[])
}

/// Builds `root` into `<tmp>/exe/<name>` and asserts the build succeeded
/// and printed nothing on standard output (D-937).
fn built(root: &Path, tmp: &Path, name: &str) -> (RunOutput, PathBuf) {
    let exe = tmp.join("exe").join(name);
    let out = build(root, &exe);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert!(exe.is_file());
    (out, exe)
}

/// Runs `sh -c <script>` with `$0` set to `program`; on Windows with Git's
/// `sh` (D-3154).
fn shell(program: &Path, script: &str, dir: &Path, cache: &HarnessCache) -> RunOutput {
    let mut cmd = Command::new("sh");
    if let Some(path) = process::path_with_unix_tools() {
        cmd.env("PATH", path);
    }
    cmd.arg("-c")
        .arg(script)
        .arg(program)
        .current_dir(dir)
        .env("NO_COLOR", "1");
    cache.apply(&mut cmd);
    process::run(cmd, None, TIMEOUT).unwrap()
}

/// The executable's run, after its build's standard error, against `cheby
/// run`'s (D-1025): status, standard output and standard error.
fn assert_same(build: &RunOutput, exe: &RunOutput, run: &RunOutput) {
    assert_eq!(exe.status, run.status, "{}\n{}", exe.stderr, run.stderr);
    assert_eq!(exe.stdout, run.stdout);
    assert_eq!(format!("{}{}", build.stderr, exe.stderr), run.stderr);
}

/// 001 as an executable prints `Hello, world!` and exits 0, as `cheby
/// run` does (D-924's slice).
#[test]
fn build_001_runs() {
    let tmp = FreshDir::create("cheby-build-001").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let (build, exe) = built(&root, tmp.path(), "hello_world");
    let cache = fresh_cache();
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "Hello, world!\n");
    assert_eq!(ran.status, Some(0));
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
    // Only the executable is written, and nothing into the package
    // (D-937).
    assert!(!root.join("build").exists());
}

/// Without `-o`, the executable is `build/native/<package>`, or
/// `build/native/<module path with :: replaced by ->` for a module path
/// (D-937), with `.exe` on Windows, which `-o` does not add (D-3163), and
/// nothing else is written into the package.
// @decisions: D-3163
#[test]
fn build_default_output() {
    let tmp = FreshDir::create("cheby-build-default").unwrap();
    let root = package(
        tmp.path(),
        "app",
        "//! Prints from the root module.\n\nimport std::io\n\nfn main() {\n  io::println(\"root\")\n}\n",
    );
    std::fs::create_dir_all(root.join("src/tools")).unwrap();
    std::fs::write(
        root.join("src/tools/migrate.cheby"),
        "//! Prints from a tool.\n\nimport std::io\n\nfn main() {\n  io::println(\"tool\")\n}\n",
    )
    .unwrap();
    let cache = fresh_cache();
    let out = cheby(&root, &["build"], &cache, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("", ""));
    let exe = root.join("build/native/app");
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "root\n");
    let out = cheby(&root, &["build", "app::tools::migrate"], &cache, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let exe = root.join("build/native/app-tools-migrate");
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "tool\n");
    let mut written: Vec<String> = std::fs::read_dir(root.join("build/native"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    written.sort();
    // D-2920, D-3211: a macOS executable has its `.dSYM` beside it, and a
    // Windows one its PDB.
    let expected: &[&str] = if cfg!(target_os = "macos") {
        &[
            "app",
            "app-tools-migrate",
            "app-tools-migrate.dSYM",
            "app.dSYM",
        ]
    } else if cfg!(windows) {
        &[
            "app-tools-migrate.exe",
            "app-tools-migrate.pdb",
            "app.exe",
            "app.pdb",
        ]
    } else {
        &["app", "app-tools-migrate"]
    };
    assert_eq!(written, expected);
    // A relative `-o` is taken from the current directory.
    let out = cheby(&root.join("src"), &["build", "-o", "../out/x"], &cache, &[]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert!(root.join("out/x").is_file());
}

/// The package of the stream tests: one line on each output stream.
const STREAMS: &str = "//! Writes one line to each output stream.\n\nimport std::io\n\nfn main() {\n  io::println(\"out\")\n  io::eprintln(\"err\")\n}\n";

/// Closed standard streams behave as a null device in an executable as
/// under `cheby run` (D-474, D-925): the program exits with 0.
// @decisions: D-925
#[test]
fn build_closed_streams() {
    let tmp = FreshDir::create("cheby-build-streams").unwrap();
    let root = package(tmp.path(), "streams", STREAMS);
    let (build, exe) = built(&root, tmp.path(), "streams");
    let cache = fresh_cache();
    for redirects in ["<&-", ">&-", "2>&-", "<&- >&- 2>&-"] {
        let ran = shell(&exe, &format!("exec \"$0\" {redirects}"), &root, &cache);
        let run = shell(
            Path::new(CHEBY),
            &format!("exec \"$0\" run {redirects}"),
            &root,
            &cache,
        );
        assert_eq!(ran.status, Some(0), "{redirects}: {}", ran.stderr);
        assert_same(&build, &ran, &run);
    }
}

/// An executable whose output goes to a reader that closes early ends
/// with status 1, as `cheby run` does (D-306, D-925: `SIGPIPE` is
/// ignored, so the write fails with `EPIPE`).
#[test]
fn build_early_closing_reader() {
    let tmp = FreshDir::create("cheby-build-pipe").unwrap();
    let root = package(
        tmp.path(),
        "lines",
        "//! Prints many lines.\n\nimport std::io\n\nfn lines(n: Int) {\n  case n {\n    0 => Nil\n    _ => {\n      io::println(\"line {n}\")\n      lines(n - 1)\n    }\n  }\n}\n\nfn main() {\n  lines(200000)\n}\n",
    );
    let (build, exe) = built(&root, tmp.path(), "lines");
    let cache = fresh_cache();
    // The writer's status goes to standard error; `head` reads one line.
    let script = |args: &str| format!("{{ \"$0\" {args}; echo \"status=$?\" >&2; }} | head -n 1");
    let ran = shell(&exe, &script(""), &root, &cache);
    let run = shell(Path::new(CHEBY), &script("run"), &root, &cache);
    assert_eq!(ran.stdout, "line 200000\n");
    assert!(ran.stderr.ends_with("status=1\n"), "{}", ran.stderr);
    assert_same(&build, &ran, &run);
}

/// A panic in an executable prints the two lines of §11.6 and exits with
/// 101, as under `cheby run` (D-926).
#[test]
fn build_panic() {
    let tmp = FreshDir::create("cheby-build-panic").unwrap();
    let root = package(
        tmp.path(),
        "boom",
        "//! Overflows an `I16`.\n\nfn main() {\n  let x: I16 = 32767\n  let _ = x + 1\n}\n",
    );
    let (build, exe) = built(&root, tmp.path(), "boom");
    let cache = fresh_cache();
    let ran = process::run(
        {
            let mut cmd = Command::new(&exe);
            cmd.current_dir(&root);
            cmd
        },
        None,
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(ran.status, Some(101));
    assert_eq!(ran.stderr.lines().count(), 2, "{}", ran.stderr);
    assert!(ran.stderr.starts_with("panicked at "), "{}", ran.stderr);
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// A missing runtime archive is a tool error naming the path and the
/// command that builds it (D-929); nothing is written.
// @decisions: D-1114
#[test]
fn build_missing_archive() {
    let tmp = FreshDir::create("cheby-build-noarchive").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let missing = tmp.path().join("nowhere/libcheby_rt_exe.a");
    let exe = tmp.path().join("hello_world.exe");
    let cache = fresh_cache();
    let out = cheby(
        &root,
        &["build", "-o", exe.to_str().unwrap()],
        &cache,
        &[("CHEBY_RT_ARCHIVE", missing.to_str().unwrap())],
    );
    assert_eq!(out.status, Some(1));
    assert_eq!(
        out.stderr,
        format!(
            "error: the runtime archive `{}` does not exist, and `cheby build` links it into every \
             executable; {BUILD_ARCHIVE}\n",
            missing.display()
        )
    );
    assert!(!exe.exists());
    // A relative CHEBY_RT_ARCHIVE is a tool error too.
    let out = cheby(
        &root,
        &["build", "-o", exe.to_str().unwrap()],
        &cache,
        &[("CHEBY_RT_ARCHIVE", "libcheby_rt_exe.a")],
    );
    assert_eq!(out.status, Some(1));
    assert_eq!(
        out.stderr,
        "error: CHEBY_RT_ARCHIVE must be an absolute path, but it is `libcheby_rt_exe.a`\n"
    );
    // One that is there and is no archive.
    let text = tmp.path().join("text.a");
    std::fs::write(&text, "no archive\n").unwrap();
    let out = cheby(
        &root,
        &["build", "-o", exe.to_str().unwrap()],
        &cache,
        &[("CHEBY_RT_ARCHIVE", text.to_str().unwrap())],
    );
    assert_eq!(out.status, Some(1));
    let head = format!(
        "error: the runtime archive `{}` cannot be read (",
        text.display()
    );
    assert!(out.stderr.starts_with(&head), "{}", out.stderr);
    assert!(
        out.stderr.ends_with(&format!("); {BUILD_ARCHIVE}\n")),
        "{}",
        out.stderr
    );
}

/// D-1114: an `lld` that cannot be started and one that fails are tool errors
/// with their own texts, and nothing is written.
// @decisions: D-1114
#[test]
#[cfg(unix)]
fn build_without_a_working_lld() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = FreshDir::create("cheby-build-lld-fails").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let exe = tmp.path().join("nothing.exe");
    let cache = fresh_cache();
    let lld = tmp.path().join("my-lld");
    let build = || {
        let out = cheby(
            &root,
            &["build", "-o", exe.to_str().unwrap()],
            &cache,
            &[("CHEBY_LLD", lld.to_str().unwrap())],
        );
        assert_eq!(out.status, Some(1), "{}", out.stderr);
        assert!(!exe.exists());
        out.stderr
    };
    std::fs::write(&lld, "#!/bin/sh\necho 'no space left'\nexit 7\n").unwrap();
    std::fs::set_permissions(&lld, std::fs::Permissions::from_mode(0o644)).unwrap();
    let refused = build();
    let head = format!(
        "error: `cheby build` links with `lld`, but `{}` could not be run: ",
        lld.display()
    );
    assert!(refused.starts_with(&head), "{refused}");
    std::fs::set_permissions(&lld, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        build(),
        "error: linking with `lld` failed (exit status: 7):\nno space left\n"
    );
}

/// No command starts the C compiler to link (D-2474, D-3181, D-3182): with a
/// `cc` that refuses everything but to compile and to say where its
/// libraries are, a package with C code runs, and its executable is built.
/// The C code needs what a link by `cc` would add: functions of libm and of
/// the compiler, a constructor, `atexit`, and on this system's glibc
/// whatever version its headers ask for.
// @decisions: D-2474, D-3181, D-3182
#[test]
#[cfg(unix)]
fn build_native_code_without_linking_by_cc() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = FreshDir::create("cheby-build-native-lld").unwrap();
    let root = package_files(
        tmp.path(),
        "targets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n[native]\nsources = [\"src/app.c\"]\nlibraries = [\"m\"]\n",
        &[
            (
                "app.c",
                "#include <math.h>\n#include <stdint.h>\n#include <stdlib.h>\n#include <unistd.h>\n\
                 static int64_t base;\n\
                 __attribute__((constructor)) static void start(void) { base = 40; }\n\
                 static void leave(void) { if (write(1, \"left\\n\", 5) != 5) _exit(3); }\n\
                 int64_t app_answer(int64_t n) {\n\
                 \x20 atexit(leave);\n\
                 \x20 unsigned __int128 wide = ((unsigned __int128)n << 64) + strtol(\"7\", 0, 10);\n\
                 \x20 return base + (int64_t)(wide / (uint64_t)n >> 63) + (int64_t)floor(cbrt((double)n * n * n) + 0.5) - n;\n\
                 }\n",
            ),
            (
                "main.cheby",
                "//! Calls C.\n\nimport std::io\n\n@external(native, \"app_answer\")\nfn answer(n: Int) -> Int\n\n\
                 fn main() {\n  let n = answer(5)\n  io::println(\"{n}\")\n}\n",
            ),
        ],
    );
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("cc"))
        .find(|cc| cc.is_file())
        .unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cc = bin.join("cc");
    std::fs::write(
        &cc,
        format!(
            "#!/bin/sh\ncase \" $* \" in\n*' -c '*|' -print-'*|' --version ') exec '{}' \"$@\";;\nesac\n\
             echo \"cc was asked to link: $*\" >&2\nexit 99\n",
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
    let env = [("PATH", path.to_str().unwrap())];
    let cache = fresh_cache();
    let exe = tmp.path().join("app.exe");
    let ran = cheby(&root, &["run"], &cache, &env);
    assert_eq!(ran.stderr, "");
    assert_eq!((ran.stdout.as_str(), ran.status), ("42\nleft\n", Some(0)));
    let built = cheby(&root, &["build", "-o", exe.to_str().unwrap()], &cache, &env);
    assert_eq!(built.status, Some(0), "{}", built.stderr);
    let run = Command::new(&exe).output().unwrap();
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "42\nleft\n");
}

/// D-933: `cc` comes from `PATH` and `CC`, `LD`, `CFLAGS` and `LDFLAGS` change
/// nothing: with a compiler and a linker that do not exist and flags that no
/// compiler takes, the executable is the same bytes.
// @decisions: D-933
#[test]
fn build_ignores_the_environments_compiler() {
    let tmp = FreshDir::create("cheby-build-env").unwrap();
    let root = package_files(
        tmp.path(),
        "targets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n[native]\nsources = [\"src/twice.c\"]\n",
        &[
            (
                "twice.c",
                "#include <stdint.h>\n#include <cheby.h>\nint64_t app_twice(int64_t n) { return n * 2; }\n",
            ),
            (
                "main.cheby",
                "//! Calls C.\n\nimport std::io\n\n@external(native, \"app_twice\")\nfn twice(n: Int) -> Int\n\n\
                 fn main() {\n  let n = twice(21)\n  io::println(\"{n}\")\n}\n",
            ),
        ],
    );
    let build = |out: &str, env: &[(&str, &str)]| {
        let exe = tmp.path().join(out).join("app");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        // A cache of its own, so that the C source is compiled again.
        let built = cheby(
            &root,
            &["build", "-o", exe.to_str().unwrap()],
            &fresh_cache(),
            env,
        );
        assert_eq!(built.status, Some(0), "{}", built.stderr);
        std::fs::read(&exe).unwrap()
    };
    let plain = build("plain", &[]);
    let changed = build(
        "changed",
        &[
            ("CC", "/nowhere/cc"),
            ("LD", "/nowhere/ld"),
            ("CFLAGS", "--no-such-flag"),
            ("LDFLAGS", "--no-such-flag"),
        ],
    );
    assert!(plain == changed, "the environment changed the executable");
}

/// `CHEBY_LLD` names the `lld` a build links with (D-2601): a relative
/// path and a missing file are tool errors before anything links, and an
/// `lld` of any name links an executable that names LLD as its linker. The
/// toolchain's `rust-lld` stands in for the bundled one.
#[test]
#[cfg(target_os = "linux")]
fn build_with_cheby_lld() {
    let tmp = FreshDir::create("cheby-build-lld").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let exe = tmp.path().join("hello_world.exe");
    let cache = fresh_cache();
    let build = |lld: &str| {
        cheby(
            &root,
            &["build", "-o", exe.to_str().unwrap()],
            &cache,
            &[("CHEBY_LLD", lld)],
        )
    };
    let out = build("ld.lld");
    assert_eq!(out.status, Some(1));
    assert!(
        out.stderr
            .starts_with("error: CHEBY_LLD must be an absolute path"),
        "{}",
        out.stderr
    );
    let missing = tmp.path().join("nowhere/ld.lld");
    let out = build(missing.to_str().unwrap());
    assert_eq!(out.status, Some(1));
    assert!(
        out.stderr.contains(missing.to_str().unwrap()),
        "{}",
        out.stderr
    );
    assert!(!exe.exists());

    let out = build(rust_lld().to_str().unwrap());
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let run = Command::new(&exe).output().unwrap();
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "Hello, world!\n");
    let bytes = std::fs::read(&exe).unwrap();
    assert!(
        bytes.windows(11).any(|w| w == b"Linker: LLD"),
        "the executable names no LLD"
    );
}

/// The toolchain's `rust-lld`, which stands in for the bundled `lld`.
fn rust_lld() -> PathBuf {
    let libdir = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    let libdir = PathBuf::from(String::from_utf8(libdir.stdout).unwrap().trim());
    libdir
        .parent()
        .unwrap()
        .join("bin")
        .join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX))
}

/// A Linux build without `[native]` code needs no C compiler (D-2754): a
/// `cc` first on `PATH` that fails is never
/// run. The executable reads its arguments, which the start code's `init`
/// hands to the runtime through `.init_array` (D-2756), loads through the
/// system's dynamic loader, and needs only glibc 2.28's versions of
/// D-1113's libraries (D-2473, D-2755, D-2757).
#[test]
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn build_without_cc() {
    use object::read::elf::ElfFile64;
    use object::{Endianness, Object as _, ObjectSection as _};

    let tmp = FreshDir::create("cheby-build-no-cc").unwrap();
    let root = tmp.path().join("greet");
    copy_dir(&examples().join("002_greet"), &root);
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ran = tmp.path().join("cc-ran");
    let poison = bin.join("cc");
    std::fs::write(
        &poison,
        format!("#!/bin/sh\ntouch '{}'\nexit 99\n", ran.display()),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&poison, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let exe = tmp.path().join("greet.exe");
    let out = cheby(
        &root,
        &["build", "-o", exe.to_str().unwrap()],
        &fresh_cache(),
        &[("PATH", path.to_str().unwrap())],
    );
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert!(!ran.exists(), "the build ran cc");
    let run = Command::new(&exe).arg("Ada").output().unwrap();
    assert!(run.status.success(), "{run:?}");
    let expected = std::fs::read_to_string(examples().join("002_greet/expected.stdout")).unwrap();
    assert_eq!(String::from_utf8(run.stdout).unwrap(), expected);

    let bytes = std::fs::read(&exe).unwrap();
    let file = ElfFile64::<Endianness>::parse(&*bytes).unwrap();
    let endian = file.endian();
    let interp = file.section_by_name(".interp").unwrap().data().unwrap();
    let loader: &[u8] = if cfg!(target_arch = "aarch64") {
        b"/lib/ld-linux-aarch64.so.1\0"
    } else {
        b"/lib64/ld-linux-x86-64.so.2\0"
    };
    assert_eq!(interp, loader);
    let sections = file.elf_section_table();
    let (mut verneeds, link) = sections.gnu_verneed(endian, &*bytes).unwrap().unwrap();
    let strings = sections.strings(endian, &*bytes, link).unwrap();
    let libraries = [
        "libgcc_s.so.1",
        "libutil.so.1",
        "librt.so.1",
        "libpthread.so.0",
        "libm.so.6",
        "libdl.so.2",
        "libc.so.6",
        "ld-linux-x86-64.so.2",
        "ld-linux-aarch64.so.1",
    ];
    while let Some((verneed, mut auxes)) = verneeds.next().unwrap() {
        let library = String::from_utf8_lossy(verneed.file(endian, strings).unwrap()).into_owned();
        assert!(libraries.contains(&library.as_str()), "{library}");
        while let Some(aux) = auxes.next().unwrap() {
            let version = String::from_utf8_lossy(aux.name(endian, strings).unwrap()).into_owned();
            let glibc = version.strip_prefix("GLIBC_");
            let numbers: Vec<u32> = glibc
                .unwrap_or("0")
                .split('.')
                .map(|n| n.parse().unwrap())
                .collect();
            assert!(
                version.starts_with("GCC_") || numbers <= vec![2, 28],
                "{library} {version}"
            );
        }
    }
}

/// A macOS build without `[native]` code needs no Xcode tools (D-2471,
/// D-2792): with `cc`,
/// `clang`, `ld` and `xcrun` first on `PATH` failing, and
/// `DEVELOPER_DIR` naming an empty directory, so that `/usr/bin`'s shims
/// find no tools either, 002 builds and runs. Its executable loads only
/// `libSystem` (D-2793), needs macOS 13.3 (D-2766), and has the ad-hoc
/// signature that `codesign` verifies (D-2795), and a second build from
/// another directory with another cache is the same bytes (D-934).
// @decisions: D-2471
#[test]
#[cfg(target_os = "macos")]
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the load commands it checks"
)]
fn build_without_xcode() {
    use std::os::unix::fs::PermissionsExt as _;

    use object::Endianness;
    use object::macho::{self, MachHeader64};
    use object::read::macho::{LoadCommandVariant, MachHeader as _};

    let tmp = FreshDir::create("cheby-build-no-xcode").unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ran = tmp.path().join("tools-ran");
    for tool in ["cc", "clang", "ld", "ld64", "xcrun", "xcode-select"] {
        let poison = bin.join(tool);
        std::fs::write(
            &poison,
            format!("#!/bin/sh\necho {tool} >> '{}'\nexit 99\n", ran.display()),
        )
        .unwrap();
        std::fs::set_permissions(&poison, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let developer = tmp.path().join("no-developer-dir");
    std::fs::create_dir_all(&developer).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let build_in = |dir: &str| -> PathBuf {
        let root = tmp.path().join(dir).join("greet");
        copy_dir(&examples().join("002_greet"), &root);
        let exe = tmp.path().join(dir).join("out/greet");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let out = cheby(
            &root,
            &["build", "-o", exe.to_str().unwrap()],
            &fresh_cache(),
            &[
                ("PATH", path.to_str().unwrap()),
                ("DEVELOPER_DIR", developer.to_str().unwrap()),
            ],
        );
        assert_eq!(out.status, Some(0), "{}", out.stderr);
        exe
    };
    let first = build_in("first");
    let second = build_in("second/deeper");
    assert!(
        !ran.exists(),
        "the build ran {}",
        std::fs::read_to_string(&ran).unwrap_or_default()
    );
    let bytes = std::fs::read(&first).unwrap();
    assert!(
        bytes == std::fs::read(&second).unwrap(),
        "two builds from two directories differ"
    );
    let run = Command::new(&first).arg("Ada").output().unwrap();
    assert!(run.status.success(), "{run:?}");
    let expected = std::fs::read_to_string(examples().join("002_greet/expected.stdout")).unwrap();
    assert_eq!(String::from_utf8(run.stdout).unwrap(), expected);

    let endian = Endianness::Little;
    let header = MachHeader64::<Endianness>::parse(&*bytes, 0).unwrap();
    let mut commands = header.load_commands(endian, &*bytes, 0).unwrap();
    let (mut dylibs, mut minos, mut signed) = (Vec::new(), None, false);
    while let Some(command) = commands.next().unwrap() {
        match command.variant().unwrap() {
            LoadCommandVariant::Dylib(dylib) => {
                let name = command.string(endian, dylib.dylib.name).unwrap();
                dylibs.push(String::from_utf8_lossy(name).into_owned());
            }
            LoadCommandVariant::BuildVersion(version, _) => {
                minos = Some(version.minos.get(endian).0);
            }
            LoadCommandVariant::LinkeditData(_) if command.cmd() == macho::LC_CODE_SIGNATURE => {
                signed = true;
            }
            _ => {}
        }
    }
    assert_eq!(dylibs, ["/usr/lib/libSystem.B.dylib"]);
    assert_eq!(minos, Some(0x000d_0300), "macOS 13.3");
    assert!(signed, "LC_CODE_SIGNATURE");
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--verbose"])
        .arg(&first)
        .output()
        .unwrap();
    assert!(verify.status.success(), "{verify:?}");
}

/// An archive without this `cheby`'s runtime ID's symbol is the stale
/// archive's tool error, before anything links (D-930).
// @decisions: D-1114
#[test]
fn build_stale_archive() {
    let tmp = FreshDir::create("cheby-build-stale").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let stale = tmp.path().join("libstale.a");
    std::fs::write(&stale, b"!<arch>\n").unwrap();
    let exe = tmp.path().join("hello_world.exe");
    let cache = fresh_cache();
    let out = cheby(
        &root,
        &["build", "-o", exe.to_str().unwrap()],
        &cache,
        &[("CHEBY_RT_ARCHIVE", stale.to_str().unwrap())],
    );
    assert_eq!(out.status, Some(1));
    let head = format!(
        "error: the runtime archive `{}` was built from other runtime sources than this `cheby` (it \
         does not define `cheby_rt_id$",
        stale.display()
    );
    let rest = out.stderr.strip_prefix(&head).unwrap_or_else(|| {
        panic!("{}", out.stderr);
    });
    let (hash, rest) = rest.split_once('`').unwrap();
    assert!(
        hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "{hash}"
    );
    assert_eq!(rest, format!("); {BUILD_ARCHIVE}\n"));
    assert!(!exe.exists());
}

/// A program that reaches a constant builds (D-924's refusal of constants
/// ended when constants reached executables as images, D-979): the
/// executable prints the constant as `cheby run` does (D-1025).
#[test]
fn build_constants_reach_executables() {
    let tmp = FreshDir::create("cheby-build-const").unwrap();
    let root = package(
        tmp.path(),
        "limits",
        "//! Prints a constant.\n\nimport std::io\n\nconst limit: Int = 3\n\nfn main() {\n  io::println(\"{limit}\")\n}\n",
    );
    let (build, exe) = built(&root, tmp.path(), "limits");
    let cache = fresh_cache();
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "3\n");
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// D-539, D-979: two constants that share a map share one collection in
/// an executable: the later constant's image refers to the earlier one's
/// map by path and index, so the program object stores the map once, and
/// installation gives both the one collection. The executable prints what
/// `cheby run` prints.
#[test]
fn build_constants_shared_map_is_one_collection() {
    let tmp = FreshDir::create("cheby-build-const-shared").unwrap();
    let root = package(
        tmp.path(),
        "shared",
        r#"//! Two constants that share a map.

import std::io
import std::map

const base: map::Map<String, Int> = map::from_list([("a", 1), ("b", 2)])

const pair: (map::Map<String, Int>, Int) = (base, 3)

fn main() {
  let (table, n) = pair
  let same = table == base
  let size = map::size(table)
  let b = map::get(table, "b")
  io::println("{same} {size} {n} {b:?}")
}
"#,
    );
    let (build, exe) = built(&root, tmp.path(), "shared");
    let bytes = std::fs::read(&exe).unwrap();
    let count = |needle: &[u8]| bytes.windows(needle.len()).filter(|w| *w == needle).count();
    // One image each, in D-535's order; the pair's refers to the base's
    // map (an earlier image's object: tag 3, the path, the index).
    assert_eq!(count(b"CHBV\x01\x0cshared::base"), 1);
    assert_eq!(count(b"CHBV\x01\x0cshared::pair"), 1);
    assert_eq!(count(b"\x03\x0cshared::base"), 1);
    let cache = fresh_cache();
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "True 2 3 Some(2)\n");
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// A constant of a user record that holds a std type with `@std_hooks`
/// (`sorted_map::SortedMap`; user code cannot write `@std_hooks`, §4.8)
/// prints, compares and hashes in an executable as under `cheby run`
/// (D-979, D-1025): installation registers the record's layout and
/// `SortedMap`'s hooks first, and builds the set of records with the hooks'
/// hashes (D-196).
#[test]
fn build_constants_user_record_with_std_hooks() {
    let tmp = FreshDir::create("cheby-build-const-hooks").unwrap();
    let root = package(
        tmp.path(),
        "tables",
        r#"//! A constant record that holds a sorted map, in a set.

import std::io
import std::set
import std::sorted_map

/// A named table.
type Table { Table { name: String, rows: sorted_map::SortedMap<Int, String> } }

const table: Table = Table { name: "t", rows: sorted_map::from_list([(2, "b"), (1, "a")]) }

const tables: set::Set<Table> = set::from_list([table, Table { name: "u", rows: sorted_map::new() }])

fn main() {
  io::println("{table:?}")
  let probe = Table { name: "t", rows: sorted_map::from_list([(1, "a"), (2, "b")]) }
  let same = table == probe
  let found = set::contains(tables, probe)
  let size = set::size(tables)
  io::println("{same} {found} {size}")
}
"#,
    );
    let (build, exe) = built(&root, tmp.path(), "tables");
    let cache = fresh_cache();
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    assert!(ran.stdout.ends_with("True True 2\n"), "{}", ran.stdout);
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// A program that holds a list of two million integers while it waits
/// for a line: `big` is a constant when `constant`, else built in `main`.
/// It writes `ready` to standard error once the list exists.
fn waiting_program(constant: bool) -> String {
    let (top, local) = if constant {
        ("const big: List<Int> = list::range(0, 2000000)\n\n", "")
    } else {
        ("", "  let big = list::range(0, 2000000)\n")
    };
    format!(
        "//! Holds a large list while it waits for a line.\n\nimport std::io\nimport std::list\n\n\
         {top}fn main() {{\n{local}  let n = list::length(big)\n  io::eprintln(\"ready\")\n  \
         let _ = io::read_line()\n  let m = list::length(big)\n  io::println(\"{{n}} {{m}}\")\n}}\n"
    )
}

/// The resident memory of process `pid` in KiB: `VmRSS` on Linux,
/// `tasklist`'s last column on Windows, `ps` elsewhere.
fn resident_kib(pid: u32) -> u64 {
    if cfg!(target_os = "linux") {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    } else if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/fo", "csv", "/nh", "/fi", &format!("PID eq {pid}")])
            .output()
            .unwrap();
        // A number with the separators of the system's language, then `K`.
        let line = String::from_utf8_lossy(&out.stdout).into_owned();
        let memory = line.trim().rsplit("\",\"").next().unwrap();
        let digits: String = memory.chars().filter(char::is_ascii_digit).collect();
        digits.parse().unwrap()
    } else {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}

/// Runs the executable `exe`, waits for its `ready`, and returns the
/// memory it holds then; then lets it finish and checks its output.
fn held_kib(exe: &Path) -> u64 {
    use std::io::{BufRead as _, Write as _};
    let mut child = Command::new(exe)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufReader::new(stderr).read_line(&mut line);
        let _ = sender.send(line);
    });
    let ready = receiver.recv_timeout(process::scaled_timeout(TIMEOUT).unwrap());
    let got_ready = ready.as_deref() == Ok("ready\n");
    if !got_ready {
        let _ = child.kill();
    }
    assert!(got_ready, "{} did not get ready: {ready:?}", exe.display());
    let held = resident_kib(child.id());
    child.stdin.take().unwrap().write_all(b"\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "2000000 2000000\n");
    held
}

/// The wave-6 review's R-1: an executable whose constant is a large list
/// holds about what the same list built at run time holds (D-979): the
/// installer builds the list straight from the program object's image,
/// with no decoded copy of every element and no copy of the table, so the
/// image's bytes, mapped from the file, are its only extra (about 1.7
/// times the run-time list's resident memory on macOS). Before the fix it
/// held 6 times as much; the bound of 3 leaves room for the platforms'
/// resident-memory accounting.
#[test]
fn build_constants_cost_about_their_value() {
    let tmp = FreshDir::create("cheby-build-const-memory").unwrap();
    let constant = package(tmp.path(), "constant", &waiting_program(true));
    let runtime = package(tmp.path(), "runtime", &waiting_program(false));
    let (_, constant) = built(&constant, tmp.path(), "constant");
    let (_, runtime) = built(&runtime, tmp.path(), "runtime");
    let (constant, runtime) = (held_kib(&constant), held_kib(&runtime));
    assert!(
        constant <= 3 * runtime,
        "the constant's program holds {constant} KiB, the run-time list's {runtime} KiB"
    );
}

/// The package of the user-type tests: a type with one constructor.
const SHAPES: &str = "//! Prints the area of a square.\n\nimport std::io\n\ntype Shape { Square(Int) }\n\nfn area(shape: Shape) -> Int {\n  case shape {\n    Square(side) => side * side\n  }\n}\n\nfn main() {\n  let size = area(Square(3))\n  io::println(\"{size}\")\n}\n";

/// A program whose code uses a user type builds (D-919, D-920): its
/// executable prints `9` and exits 0, as `cheby run` does (D-1025).
#[test]
fn build_user_types_run() {
    let tmp = FreshDir::create("cheby-build-types").unwrap();
    let root = package(tmp.path(), "shapes", SHAPES);
    let (build, exe) = built(&root, tmp.path(), "shapes");
    let cache = fresh_cache();
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "9\n");
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// D-934 with user types: the shapes package built from two copies at two
/// absolute paths, with two fresh caches, under one basename gives
/// byte-identical executables; the module records hold no layout id
/// (D-915, D-920).
#[test]
fn build_user_types_twice_identical() {
    let tmp = FreshDir::create("cheby-build-types-twice").unwrap();
    let a = package(&tmp.path().join("a"), "shapes", SHAPES);
    let b = package(&tmp.path().join("b/nested/deeper"), "shapes", SHAPES);
    std::fs::create_dir_all(tmp.path().join("out-a")).unwrap();
    std::fs::create_dir_all(tmp.path().join("out-b/x")).unwrap();
    let (_, exe_a) = built(&a, &tmp.path().join("out-a"), "shapes");
    let (_, exe_b) = built(&b, &tmp.path().join("out-b/x"), "shapes");
    let (x, y) = (std::fs::read(exe_a).unwrap(), std::fs::read(exe_b).unwrap());
    assert!(
        x == y,
        "the executables differ ({} and {} bytes)",
        x.len(),
        y.len()
    );
}

/// A type with a record constructor, a positional one and a nullary one
/// (its `cb$ctor$` static, D-920), debug printed (D-463), compared with
/// `==` and used as the key of a `std::map` (hashing by type key, D-559):
/// the executable prints what `cheby run` prints (D-1025).
#[test]
fn build_user_types_print_and_compare() {
    let tmp = FreshDir::create("cheby-build-types-print").unwrap();
    let root = package(
        tmp.path(),
        "places",
        r#"//! Prints, compares and looks up user types.

import std::io
import std::map

/// A place on a grid.
type Place { Point { x: Int, y: Int }, Cell(Int, String), Nowhere }

/// What `place` is called.
fn describe(place: Place) -> String {
  case place {
    Point { x, y } => "point {x},{y}"
    Cell(n, name) => "cell {n} {name}"
    Nowhere => "nowhere"
  }
}

fn main() {
  let a = Point { x: 1, y: 2 }
  let b = Cell(3, "c")
  let c = Nowhere
  io::println("{a:?} {b:?} {c:?}")
  io::println(describe(a))
  let same = a == Point { x: 1, y: 2 }
  let mixed = a == b
  let empty = c == Nowhere
  io::println("{same} {mixed} {empty}")
  let places = map::insert(map::insert(map::insert(map::new(), a, "a"), b, "b"), c, "c")
  let found = map::get(places, Point { x: 1, y: 2 })
  let none = map::get(places, Nowhere)
  let missing = map::get(places, Cell(4, "c"))
  let size = map::size(places)
  io::println("{found:?} {none:?} {missing:?} {size}")
}
"#,
    );
    let (build, exe) = built(&root, tmp.path(), "places");
    let cache = fresh_cache();
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(
        ran.stdout,
        "Point { x: 1, y: 2 } Cell(3, \"c\") Nowhere\npoint 1,2\nTrue False True\nSome(\"a\") Some(\"c\") None 3\n"
    );
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// D-934: 001 built from two copies at two absolute paths, with two fresh
/// caches, under one basename gives byte-identical executables.
// @decisions: D-934
#[test]
fn build_twice_identical() {
    let tmp = FreshDir::create("cheby-build-twice").unwrap();
    let a = tmp.path().join("a/hello_world");
    let b = tmp.path().join("b/nested/deeper/hello_world");
    copy_dir(&example_001(), &a);
    copy_dir(&example_001(), &b);
    std::fs::create_dir_all(tmp.path().join("out-a")).unwrap();
    std::fs::create_dir_all(tmp.path().join("out-b/x")).unwrap();
    let (_, exe_a) = built(&a, &tmp.path().join("out-a"), "hello_world");
    let (_, exe_b) = built(&b, &tmp.path().join("out-b/x"), "hello_world");
    let (x, y) = (std::fs::read(exe_a).unwrap(), std::fs::read(exe_b).unwrap());
    assert!(
        x == y,
        "the executables differ ({} and {} bytes)",
        x.len(),
        y.len()
    );
}

/// D-934 on a warm cache: 001 built, then built again on the same cache,
/// whose front records hit, gives the same executable.
#[test]
fn build_warm_identical() {
    let tmp = FreshDir::create("cheby-build-warm").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let cache = fresh_cache();
    let cold = tmp.path().join("cold/hello_world");
    let warm = tmp.path().join("warm/hello_world");
    let log = tmp.path().join("warm.log");
    for exe in [&cold, &warm] {
        let out = cheby(
            &root,
            &["build", "-o", exe.to_str().unwrap()],
            &cache,
            &[("CHEBY_CACHE_LOG", log.to_str().unwrap())],
        );
        assert_eq!(out.status, Some(0), "{}", out.stderr);
    }
    // The second build's lookup log: its package module hits.
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.lines().any(|l| l == "front hello_world hit"), "{text}");
    let (x, y) = (std::fs::read(cold).unwrap(), std::fs::read(warm).unwrap());
    assert!(
        x == y,
        "the executables differ ({} and {} bytes)",
        x.len(),
        y.len()
    );
}

/// D-934's basename: a build under another basename differs from the
/// first only in `LC_UUID` and the code signature on macOS (ld64 derives
/// both from the output's name), and on Windows only in the PDB's name and
/// the hashes that follow from it (D-3255); on Linux the bytes are the same.
/// The
/// signature holds the name, so a longer name gives a longer signature:
/// its size, in `LC_CODE_SIGNATURE` and in `__LINKEDIT`'s segment
/// command, may differ too, and everything before the signature is
/// compared.
// @decisions: D-934, D-3255
#[test]
fn build_other_basename() {
    let tmp = FreshDir::create("cheby-build-basename").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let (_, first) = built(&root, tmp.path(), "hello_world");
    // On Windows a name of another length moves what lies behind it.
    let name = if cfg!(windows) {
        "other_world"
    } else {
        "greeting_program"
    };
    let (_, other) = built(&root, tmp.path(), name);
    let (x, y) = (std::fs::read(first).unwrap(), std::fs::read(other).unwrap());
    if cfg!(target_os = "macos") {
        let (allowed, signature) = macho_name_dependent(&x);
        assert_eq!(
            (allowed.clone(), signature),
            macho_name_dependent(&y),
            "the ranges moved"
        );
        assert!(x != y, "the basename changed nothing");
        for at in (0..signature).filter(|&i| x[i] != y[i]) {
            assert!(
                allowed.iter().any(|r| r.contains(&at)),
                "byte {at} differs outside LC_UUID and the code signature"
            );
        }
    } else if cfg!(windows) {
        assert_eq!(
            cheby_test_support::pe::same_but_for_the_name(&x, &y),
            Ok(())
        );
    } else {
        assert!(
            x == y,
            "the executables differ ({} and {} bytes)",
            x.len(),
            y.len()
        );
    }
}

/// The bytes of a Mach-O executable that ld64 derives from the output's
/// name, read through the load commands with `object`: the byte ranges of
/// `LC_UUID`'s 16 bytes, `LC_CODE_SIGNATURE`'s `datasize` and
/// `__LINKEDIT`'s `vmsize` and `filesize` (the signature's size), and
/// where the signature's data starts (it runs to the end of the file).
fn macho_name_dependent(bytes: &[u8]) -> (Vec<std::ops::Range<usize>>, usize) {
    use object::macho::{self, MachHeader64};
    use object::read::macho::MachHeader as _;
    let endian = object::Endianness::Little;
    let header = MachHeader64::<object::Endianness>::parse(bytes, 0).unwrap();
    let mut commands = header.load_commands(endian, bytes, 0).unwrap();
    let mut ranges = Vec::new();
    let mut signature = None;
    let mut offset = size_of::<MachHeader64<object::Endianness>>();
    while let Some(command) = commands.next().unwrap() {
        match command.cmd() {
            macho::LC_UUID => ranges.push(offset + 8..offset + 24),
            macho::LC_CODE_SIGNATURE => {
                let data = command.data::<macho::LinkeditDataCommand<object::Endianness>>();
                let data = data.unwrap();
                signature = Some(usize::try_from(data.dataoff.get(endian)).unwrap());
                ranges.push(offset + 12..offset + 16);
            }
            macho::LC_SEGMENT_64 => {
                let segment = command.data::<macho::SegmentCommand64<object::Endianness>>();
                if segment.unwrap().segname.starts_with(b"__LINKEDIT\0") {
                    // `vmsize` and `filesize` of `segment_command_64`.
                    ranges.push(offset + 32..offset + 40);
                    ranges.push(offset + 48..offset + 56);
                }
            }
            _ => {}
        }
        offset += usize::try_from(command.cmdsize()).unwrap();
    }
    assert_eq!(ranges.len(), 4, "LC_UUID, LC_CODE_SIGNATURE and __LINKEDIT");
    (ranges, signature.unwrap())
}

/// The lines of a `CHEBY_CACHE_LOG` file that start with `prefix` and a
/// space.
fn log_lines(log: &Path, prefix: &str) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.strip_prefix(prefix).is_some_and(|r| r.starts_with(' ')))
        .map(str::to_owned)
        .collect()
}

/// `cheby <args>` in `root` on `cache`, logging to a fresh `log`.
fn logged(root: &Path, args: &[&str], cache: &HarnessCache, log: &Path) -> RunOutput {
    let _ = std::fs::remove_file(log);
    cheby(
        root,
        args,
        cache,
        &[("CHEBY_CACHE_LOG", log.to_str().unwrap())],
    )
}

/// A package `app` with these files under `src/`.
fn package_files(dir: &Path, manifest_extra: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = dir.join("app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("cheby.toml"),
        format!("name = \"app\"\nversion = \"0.1.0\"\n{manifest_extra}"),
    )
    .unwrap();
    for (path, text) in files {
        std::fs::write(root.join("src").join(path), text).unwrap();
    }
    root
}

/// The root of [`three_modules`]: two other modules, one with a constant.
const THREE_MAIN: &str = "//! The root: what the two other modules give.

import std::io

import app::count
import app::label

fn main() {
  let n = count::total()
  let limit = count::limit
  io::println(label::name())
  io::println(\"total: {n}\")
  io::println(\"limit: {limit}\")
}
";

/// A module with a function and a constant; `{step}` is the body edit.
fn three_count(step: u32) -> String {
    format!(
        "//! Counting.

/// The largest count.
pub const limit: Int = steps(10, 0)

/// The total.
pub fn total() -> Int {{
  steps(4, 0) + {step}
}}

fn steps(n: Int, acc: Int) -> Int {{
  case n {{
    0 => acc
    _ => steps(n - 1, acc + n)
  }}
}}
"
    )
}

/// A module with a string; `{name}` is the body edit.
fn three_label(name: &str) -> String {
    format!(
        "//! A label.

/// The program's name.
pub fn name() -> String {{
  \"{name}\"
}}
"
    )
}

/// A three-module package with a constant.
fn three_modules(dir: &Path) -> PathBuf {
    package_files(
        dir,
        "",
        &[
            ("main.cheby", THREE_MAIN),
            ("count.cheby", &three_count(1)),
            ("label.cheby", &three_label("counter")),
        ],
    )
}

/// N9 (D-1250, D-914, D-1262, D-1264): after a one-body edit in a
/// three-module package, a second `cheby build` parses only the edited
/// module and misses only its `run` code record; it neither parses std nor
/// misses a std record, evaluates nothing (`const … hit`: the constant's
/// module set holds `count` only, D-1259, and `label` is edited), and its
/// executable prints the edit.
#[test]
fn build_cache_one_body_edit_rebuilds_one_module() {
    let tmp = FreshDir::create("cheby-build-cache-edit").unwrap();
    let root = three_modules(tmp.path());
    let cache = fresh_cache();
    let exe = tmp.path().join("exe/app");
    let out = exe.to_str().unwrap();
    let log = tmp.path().join("build.log");
    let cold = logged(&root, &["build", "-o", out], &cache, &log);
    assert_eq!(cold.status, Some(0), "{}", cold.stderr);
    std::fs::write(root.join("src/label.cheby"), three_label("counted")).unwrap();
    let warm = logged(&root, &["build", "-o", out], &cache, &log);
    assert_eq!(warm.status, Some(0), "{}", warm.stderr);
    assert_eq!(log_lines(&log, "parse"), ["parse app::label"]);
    let code: Vec<String> = log_lines(&log, "code.run");
    assert_eq!(code.len(), 3, "{code:?}");
    let misses: Vec<&String> = code.iter().filter(|l| l.ends_with(" miss")).collect();
    assert_eq!(misses, ["code.run app::label miss"]);
    assert_eq!(log_lines(&log, "parse.std"), Vec::<String>::new());
    let std = log_lines(&log, "code.std");
    assert_ne!(std, Vec::<String>::new());
    assert!(std.iter().all(|l| l.ends_with(" hit")), "{std:?}");
    assert_eq!(log_lines(&log, "const"), ["const app::count::limit hit"]);
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.stdout, "counted\ntotal: 11\nlimit: 55\n");
}

/// `cheby build` after `cheby run` misses no code record, std's included,
/// and evaluates nothing; its executable equals, byte for byte under one
/// basename, a cold build's on a fresh cache (D-914, D-934); and `cheby
/// run` after `cheby build` misses nothing either.
// @decisions: D-1285
#[test]
fn build_cache_after_run_reads_runs_records() {
    let tmp = FreshDir::create("cheby-build-cache-run").unwrap();
    let root = three_modules(tmp.path());
    let cache = fresh_cache();
    let log = tmp.path().join("cache.log");
    let run = logged(&root, &["run"], &cache, &log);
    assert_eq!(run.status, Some(0), "{}", run.stderr);
    let warm_exe = tmp.path().join("warm/app");
    let warm = logged(
        &root,
        &["build", "-o", warm_exe.to_str().unwrap()],
        &cache,
        &log,
    );
    assert_eq!(warm.status, Some(0), "{}", warm.stderr);
    for prefix in ["code.run", "code.std", "const"] {
        let lines = log_lines(&log, prefix);
        assert!(!lines.is_empty(), "{prefix}");
        assert!(lines.iter().all(|l| l.ends_with(" hit")), "{lines:?}");
    }
    assert_eq!(log_lines(&log, "code.plain"), Vec::<String>::new());
    let cold_exe = tmp.path().join("cold/app");
    let cold = build(&root, &cold_exe);
    assert_eq!(cold.status, Some(0), "{}", cold.stderr);
    let (x, y) = (
        std::fs::read(&warm_exe).unwrap(),
        std::fs::read(&cold_exe).unwrap(),
    );
    assert!(
        x == y,
        "the executables differ ({} and {} bytes)",
        x.len(),
        y.len()
    );
    let ran = process::run(Command::new(&warm_exe), None, TIMEOUT).unwrap();
    assert_same(&warm, &ran, &run);
    let back = fresh_cache();
    let built_first = build_on(&root, &tmp.path().join("first/app"), &back);
    assert_eq!(built_first.status, Some(0), "{}", built_first.stderr);
    let again = logged(&root, &["run"], &back, &log);
    assert_eq!(again.status, Some(0), "{}", again.stderr);
    for prefix in ["code.run", "code.std", "const"] {
        let lines = log_lines(&log, prefix);
        assert!(!lines.is_empty(), "{prefix}");
        assert!(lines.iter().all(|l| l.ends_with(" hit")), "{lines:?}");
    }
}

/// `cheby build -o <exe>` of `root` on `cache`.
fn build_on(root: &Path, exe: &Path, cache: &HarnessCache) -> RunOutput {
    cheby(root, &["build", "-o", exe.to_str().unwrap()], cache, &[])
}

/// Under the runtime's poisoning mode (`CHEBY_RT_POISON=1`, as every child
/// of the harnesses runs; a debug toolchain's checked count operations,
/// D-565), `cheby build` compiles as `cheby run`'s JIT does: a cold build
/// links (its program object's trampolines equal the std records', D-918),
/// a build after `cheby run` reads its checked records and misses none, and
/// both executables print what `cheby run` prints.
#[test]
fn build_cache_poisoned_build_reads_runs_records() {
    let tmp = FreshDir::create("cheby-build-cache-poison").unwrap();
    let root = copy_of_001(tmp.path());
    let poison = [("CHEBY_RT_POISON", "1")];
    let cold_cache = fresh_cache();
    let cold_exe = tmp.path().join("cold/hello_world");
    let cold = cheby(
        &root,
        &["build", "-o", cold_exe.to_str().unwrap()],
        &cold_cache,
        &poison,
    );
    assert_eq!(cold.status, Some(0), "{}", cold.stderr);
    let cache = fresh_cache();
    let log = tmp.path().join("poison.log");
    let run = cheby(&root, &["run"], &cache, &poison);
    assert_eq!(run.status, Some(0), "{}", run.stderr);
    let warm_exe = tmp.path().join("warm/hello_world");
    let warm = cheby(
        &root,
        &["build", "-o", warm_exe.to_str().unwrap()],
        &cache,
        &[
            ("CHEBY_RT_POISON", "1"),
            ("CHEBY_CACHE_LOG", log.to_str().unwrap()),
        ],
    );
    assert_eq!(warm.status, Some(0), "{}", warm.stderr);
    let code = log_lines(&log, "code.run");
    assert!(code.iter().all(|l| l.ends_with(" hit")), "{code:?}");
    for exe in [&cold_exe, &warm_exe] {
        let ran = process::run(Command::new(exe), None, TIMEOUT).unwrap();
        assert_same(&warm, &ran, &run);
    }
}

/// A root module with a `priv` `main` (§4.2.1, D-163).
const PRIVATE_MAIN: &str = "//! `main` may be `priv`.

import std::io

priv fn main() {
  io::println(\"hello\")
}
";

/// Runs the executable `cheby build -o <exe>` writes from `root` on `cache`,
/// and asserts that it prints `expected`. `args` come after `build`.
fn builds_and_prints(root: &Path, args: &[&str], cache: &HarnessCache, expected: &str) {
    let exe = root.join("exe");
    let mut all = vec!["build", "-o", exe.to_str().unwrap()];
    all.extend(args);
    let built = cheby(root, &all, cache, &[]);
    assert_eq!(built.status, Some(0), "{}", built.stderr);
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stdout, expected);
}

/// `cheby run <args>` from `root` on `cache`, which must print `expected`.
fn runs_and_prints(root: &Path, args: &[&str], cache: &HarnessCache, expected: &str) {
    let mut all = vec!["run"];
    all.extend(args);
    let ran = cheby(root, &all, cache, &[]);
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stdout, expected);
}

/// A warm interface holds no signature for a private item, and `main`'s
/// entry is lowered against one, so a private `main`'s module is checked
/// on every command. The third step reads the facts `cheby run` wrote.
#[test]
fn a_private_main_runs_and_builds_cold_and_warm() {
    let tmp = FreshDir::create("cheby-build-private-main").unwrap();
    let root = package(tmp.path(), "app", PRIVATE_MAIN);
    let cache = fresh_cache();
    runs_and_prints(&root, &[], &cache, "hello\n");
    runs_and_prints(&root, &[], &cache, "hello\n");
    builds_and_prints(&root, &[], &cache, "hello\n");
    let cache = fresh_cache();
    builds_and_prints(&root, &[], &cache, "hello\n");
    builds_and_prints(&root, &[], &cache, "hello\n");
}

/// The same for the `main` of a module that is not the root.
#[test]
fn a_private_main_of_a_module_path_runs_and_builds_cold_and_warm() {
    let tmp = FreshDir::create("cheby-build-private-module-main").unwrap();
    let root = package(tmp.path(), "app", "fn main() {\n}\n");
    std::fs::write(root.join("src/tool.cheby"), PRIVATE_MAIN).unwrap();
    let cache = fresh_cache();
    runs_and_prints(&root, &["app::tool"], &cache, "hello\n");
    runs_and_prints(&root, &["app::tool"], &cache, "hello\n");
    builds_and_prints(&root, &["app::tool"], &cache, "hello\n");
}

/// A type whose module has a private function named as `Show`'s, which
/// does not fit the type, so `Show` does not hold (§8.2, D-164).
const OOPS: &str = "//! A type and a private `show`.

/// The type.
pub type Oops {
  Oops(Int),
}

priv fn show(n: Int) -> String {
  \"{n}\"
}

/// Makes one.
pub fn make() -> Oops {
  let _ = show(1)
  Oops(1)
}

/// A failure with one.
pub fn fail() -> Result<Int, Oops> {
  Err(make())
}
";

/// A root module that fails with [`OOPS`]'s type, printed by its debug form
/// since `Show` does not hold (D-182), with `visibility` before `main`.
fn fails_with_oops(visibility: &str, comment: &str) -> String {
    format!(
        "//! Fails with another module's type.{comment}

import std::io

import app::lib

{visibility}fn main() -> Result<Nil, lib::Oops> {{
  io::println(\"hello\")
  Err(lib::make())
}}
"
    )
}

/// `cheby run` from `root` on `cache`: the fields of its output that must
/// not change.
fn run_output(root: &Path, cache: &HarnessCache) -> (Option<i32>, String, String) {
    let ran = cheby(root, &["run"], cache, &[]);
    (ran.status, ran.stdout, ran.stderr)
}

/// A warm command adds a hit's private functions without their signatures
/// (D-1256). `Show` of a type there must not take one for an item in error,
/// which would count as satisfied: warm equals cold (D-1136, D-164).
#[test]
fn a_hidden_function_satisfies_nothing_after_an_edit() {
    let tmp = FreshDir::create("cheby-build-hidden-show").unwrap();
    let main = fails_with_oops("", "");
    let root = package_files(
        tmp.path(),
        "",
        &[("main.cheby", &main), ("lib.cheby", OOPS)],
    );
    let cache = fresh_cache();
    let cold = run_output(&root, &cache);
    assert_eq!(cold.0, Some(1), "{}", cold.2);
    assert_eq!(cold.1, "hello\n");
    assert!(cold.2.contains("Oops(1)"), "{}", cold.2);
    assert_eq!(run_output(&root, &cache), cold);
    let edited = fails_with_oops("", "\n\n// An edit that changes no code.");
    std::fs::write(root.join("src/main.cheby"), edited).unwrap();
    assert_eq!(run_output(&root, &cache), cold);
    assert_eq!(run_output(&root, &cache), cold);
}

/// The same with a private `main`, whose module is checked on every warm
/// command with no edit at all, and `cheby test` with a test that fails with
/// the type.
#[test]
fn a_hidden_function_satisfies_nothing_for_a_private_main() {
    let tmp = FreshDir::create("cheby-build-hidden-show-main").unwrap();
    let main = "//! A private `main`, and a test that fails with the type.

import std::io
import std::result

import app::lib

priv fn main() -> Result<Nil, lib::Oops> {
  io::println(\"hello\")
  Err(lib::make())
}

test \"fails\" {
  use n <- result::try(lib::fail())
  assert n == 1
  Ok(Nil)
}
";
    let root = package_files(tmp.path(), "", &[("main.cheby", main), ("lib.cheby", OOPS)]);
    let cache = fresh_cache();
    let cold = run_output(&root, &cache);
    assert_eq!(cold.0, Some(1), "{}", cold.2);
    assert_eq!(run_output(&root, &cache), cold);
    let tested = cheby(&root, &["test"], &cache, &[]);
    assert_eq!(tested.status, Some(1), "{}", tested.stderr);
    assert!(tested.stdout.contains("Oops(1)"), "{}", tested.stdout);
    for _ in 0..2 {
        let again = cheby(&root, &["test"], &cache, &[]);
        assert_eq!(again.status, Some(1), "{}", again.stderr);
        assert!(again.stdout.contains("Oops(1)"), "{}", again.stdout);
        assert!(
            !again.stderr.contains("internal compiler error"),
            "{}",
            again.stderr
        );
    }
}

/// A module checked warm that needs `Show` of such a type reports what a
/// cold check reports: E0063, with the reason a cold check gives (D-1136).
#[test]
fn a_hidden_function_leaves_e0063_as_cold_as_it_was() {
    let tmp = FreshDir::create("cheby-build-hidden-e0063").unwrap();
    let main = fails_with_oops("", "");
    let wrong = "//! Needs `Show` of a type that lacks it.

import std::io

import app::lib

fn main() {
  let oops = lib::make()
  io::println(\"{oops}\")
}
";
    let root = package_files(
        tmp.path(),
        "",
        &[("main.cheby", &main), ("lib.cheby", OOPS)],
    );
    let cache = fresh_cache();
    assert_eq!(run_output(&root, &cache).0, Some(1));
    assert_eq!(run_output(&root, &cache).0, Some(1));
    std::fs::write(root.join("src/main.cheby"), wrong).unwrap();
    let cold = run_output(&root, &fresh_cache());
    assert_eq!(cold.0, Some(1), "{}", cold.2);
    assert!(cold.2.contains("error[E0063]"), "{}", cold.2);
    assert_eq!(run_output(&root, &cache), cold);
    assert_eq!(run_output(&root, &cache), cold);
}

/// `main` of `js` on native: the item does not exist there (§12.6), so the
/// module has no `main` (D-464), cold and warm, in `cheby run` and in
/// `cheby build`. `cheby test` needs no `main`.
fn has_no_main_on_native(root: &Path, cache: &HarnessCache, path: &[&str], shown: &str) {
    let message = format!("error: module `{shown}` has no `main` function\n");
    let mut run = vec!["run"];
    run.extend(path);
    let exe = root.join("exe");
    let mut build = vec!["build", "-o", exe.to_str().unwrap()];
    build.extend(path);
    for args in [&run, &run, &build, &build, &run] {
        let out = cheby(root, args, cache, &[]);
        assert_eq!(out.status, Some(1), "{args:?}: {}", out.stderr);
        assert_eq!(out.stderr, message, "{args:?}");
        assert_eq!(out.stdout, "", "{args:?}");
    }
    assert!(!exe.exists());
}

/// Each way of writing a `main` of `js`, and of `native` beside them.
#[test]
fn a_main_of_another_target_is_no_main() {
    let body = "fn main() {\n  io::println(\"hello\")\n}\n";
    for (n, (inner, outer)) in [
        ("", "@target(js)\n"),
        ("", "@target(js)\npriv "),
        ("", "@target(js)\npub "),
        ("@!target(js)\n", ""),
        ("@!target(js)\n", "priv "),
    ]
    .into_iter()
    .enumerate()
    {
        let tmp = FreshDir::create(&format!("cheby-build-js-main-{n}")).unwrap();
        let text = format!("//! `main` of `js`.\n\n{inner}import std::io\n\n{outer}{body}");
        let root = package(tmp.path(), "app", &text);
        has_no_main_on_native(&root, &fresh_cache(), &[], "app");
        // A module that is a hit: its facts are written by a run of another
        // module, which stops at no tool error. Its warm facts answer, with
        // no second attempt that would read the module.
        let root = package(tmp.path(), "second", "fn main() {\n}\n");
        std::fs::write(root.join("src/tool.cheby"), &text).unwrap();
        let cache = fresh_cache();
        runs_and_prints(&root, &[], &cache, "");
        runs_and_prints(&root, &[], &cache, "");
        let log = tmp.path().join("log");
        let out = logged(&root, &["run", "second::tool"], &cache, &log);
        assert_eq!(out.status, Some(1), "{}", out.stderr);
        let private = outer.contains("priv");
        assert_eq!(!log_lines(&log, "parse").is_empty(), private);
        has_no_main_on_native(&root, &cache, &["second::tool"], "second::tool");
    }
}

/// `cheby test` selects tests, not `main`, so a `main` of `js` stands in its
/// way no more than one that is absent.
#[test]
fn a_main_of_another_target_leaves_the_tests() {
    let tmp = FreshDir::create("cheby-build-js-main-test").unwrap();
    let text = "//! Tests beside a `main` of `js`.

@target(js)
fn main() {
}

test \"on native\" {
  assert 1 + 1 == 2
}
";
    let root = package(tmp.path(), "app", text);
    let cache = fresh_cache();
    for _ in 0..2 {
        let out = cheby(&root, &["test"], &cache, &[]);
        assert_eq!(out.status, Some(0), "{}", out.stderr);
        assert!(out.stdout.contains("1 passed"), "{}", out.stdout);
    }
}

/// `main` of `native` runs, written either way.
#[test]
fn a_main_of_native_is_the_main() {
    let body = "fn main() {\n  io::println(\"hello\")\n}\n";
    for (n, (inner, outer)) in [("", "@target(native)\n"), ("@!target(native)\n", "")]
        .into_iter()
        .enumerate()
    {
        let tmp = FreshDir::create(&format!("cheby-build-native-main-{n}")).unwrap();
        let text = format!("//! `main` of `native`.\n\n{inner}import std::io\n\n{outer}{body}");
        let root = package(tmp.path(), "app", &text);
        let cache = fresh_cache();
        runs_and_prints(&root, &[], &cache, "hello\n");
        runs_and_prints(&root, &[], &cache, "hello\n");
        builds_and_prints(&root, &[], &cache, "hello\n");
    }
}

/// A copy of 001 under `dir`.
fn copy_of_001(dir: &Path) -> PathBuf {
    let root = dir.join("hello_world");
    copy_dir(&example_001(), &root);
    root
}

/// D-942 and D-943 on a warm cache: a `[native]` package whose one
/// unreached function names a symbol nothing defines. After `cheby run`,
/// a `cheby build` takes the C object from the cache (`cobj … hit`) and
/// std's code from its records, lowers the module that names the missing
/// symbol again as `cheby run` does, the hidden stub still binds the
/// unreached symbol, and the executable links and prints what `cheby run`
/// prints.
#[test]
fn build_cache_native_objects_from_the_cache() {
    let tmp = FreshDir::create("cheby-build-cache-native").unwrap();
    let root = package_files(
        tmp.path(),
        "targets = [\"native\"]\ncapabilities = [\"foreign\"]\n\n[native]\nsources = [\"src/twice.c\"]\n",
        &[
            (
                "twice.c",
                "#include <stdint.h>\n\nint64_t app_twice(int64_t n) { return n * 2; }\n",
            ),
            (
                "main.cheby",
                "//! Doubling in C, and a binding nothing calls.

import std::io

@external(native, \"app_twice\")
fn twice(n: Int) -> Int

/// A binding nothing defines and nothing calls (D-943).
@external(native, \"app_missing_unreached\")
pub fn missing() -> Int

fn main() {
  let n = twice(21)
  io::println(\"{n}\")
}
",
            ),
        ],
    );
    let cache = fresh_cache();
    let log = tmp.path().join("cache.log");
    let run = logged(&root, &["run"], &cache, &log);
    assert_eq!(run.status, Some(0), "{}", run.stderr);
    assert_eq!(run.stdout, "42\n");
    let exe = tmp.path().join("exe/app");
    let build = logged(&root, &["build", "-o", exe.to_str().unwrap()], &cache, &log);
    assert_eq!(build.status, Some(0), "{}", build.stderr);
    let cobj = log_lines(&log, "cobj");
    assert!(!cobj.is_empty(), "no C object lookup");
    assert!(cobj.iter().all(|l| l.ends_with(" hit")), "{cobj:?}");
    // `app`'s record imports the symbol nothing defines, so both commands
    // lower `app` again to decide E0053 on its MIR (D-943): its lookup is
    // a miss under `cheby run` and `cheby build` alike, and std's hit.
    assert_eq!(log_lines(&log, "code.run"), ["code.run app miss"]);
    let std = log_lines(&log, "code.std");
    assert!(std.iter().all(|l| l.ends_with(" hit")), "{std:?}");
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_same(&build, &ran, &run);
}

/// [`built`], with the symbol table that [`kept_functions`] and
/// [`runtime_functions_marked`] read. An executable for Windows has none
/// (D-2480), so the linker of the build there is a batch file that asks
/// `lld` for one and changes nothing else.
fn built_with_symbols(root: &Path, tmp: &Path, name: &str) -> (RunOutput, PathBuf) {
    if !cfg!(windows) {
        return built(root, tmp, name);
    }
    let lld = rust_lld().display().to_string();
    let wrapper = tmp.join(format!("{name}-lld.cmd"));
    std::fs::write(&wrapper, format!("@\"{lld}\" %* /debug:symtab\r\n")).unwrap();
    let exe = tmp.join("exe").join(name);
    let out = cheby(
        root,
        &["build", "-o", exe.to_str().unwrap()],
        &fresh_cache(),
        &[("CHEBY_LLD", wrapper.to_str().unwrap())],
    );
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    (out, exe)
}

/// The names of the generated functions an executable keeps (`cb$…` text
/// symbols, without Mach-O's underscore).
fn kept_functions(exe: &Path) -> Vec<String> {
    use object::read::{Object as _, ObjectSymbol as _};
    let bytes = std::fs::read(exe).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let mut out: Vec<String> = file
        .symbols()
        .filter(|s| s.kind() == object::SymbolKind::Text)
        .filter_map(|s| s.name().ok())
        .map(|n| n.strip_prefix('_').unwrap_or(n).to_owned())
        .filter(|n| n.starts_with("cb$"))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The module with a kept function between two that nothing calls.
const GC_UTIL: &str = "//! Checks, and two functions nothing calls.

/// Nothing calls this.
pub fn before(n: Int) -> Int {
  n + 1
}

/// Fails when `n` is not positive.
pub fn check(n: Int) -> Int {
  assert n > 0
  n
}

/// Nothing calls this either.
pub fn after(n: Int) -> Int {
  n * 3
}
";

/// D-1253: the linker drops the functions of a whole module that nothing
/// reaches, with their record entries: the executable keeps `check` and
/// drops `before` and `after`, while `cheby run` loads all three; the
/// call-site table of the kept function still locates its frame, so a
/// failed assertion in it reports its location as `cheby run` does.
#[test]
fn link_gc_drops_unreached_functions_and_keeps_locations() {
    let tmp = FreshDir::create("cheby-build-link-gc").unwrap();
    let root = package_files(
        tmp.path(),
        "",
        &[
            (
                "main.cheby",
                "//! Calls one function of `util`.

import std::io

import app::util

fn main() {
  io::println(\"start\")
  let _ = util::check(0)
  Nil
}
",
            ),
            ("util.cheby", GC_UTIL),
        ],
    );
    let (build, exe) = built_with_symbols(&root, tmp.path(), "app");
    let kept = kept_functions(&exe);
    let has = |item: &str| kept.iter().any(|n| n.ends_with(&format!("$util${item}")));
    assert!(has("check"), "{kept:?}");
    assert!(!has("before"), "{kept:?}");
    assert!(!has("after"), "{kept:?}");
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(ran.status, Some(101), "{}", ran.stderr);
    assert!(ran.stderr.contains("src/util.cheby:"), "{}", ran.stderr);
    let cache = fresh_cache();
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// §8.6.1, D-530, D-1312: `dyn` values of one type that two
/// objects converted are equal in an executable, as under `cheby run`, a
/// `Set` holds one of them, and a same-named type of another module stays
/// another type. Each object holds its own copy of the descriptor
/// (D-918).
#[test]
fn dyn_values_of_two_objects_are_equal_in_an_executable() {
    const KINDS: &str = "//! Shared.\n\n/// Everything.\ninterface Any\n\n/// One field.\ntype Point {\n  x: Int,\n}\n";
    const SIDE: &str = "//! Converts here.\n\nimport dynid::kinds\n\n/// Declared in both.\ntype Own {\n  x: Int,\n}\n\n/// A shared type.\nfn make(x: Int) -> dyn kinds::Any {\n  let b: dyn kinds::Any = kinds::Point { x }\n  b\n}\n\n/// This module's type.\nfn own(x: Int) -> dyn kinds::Any {\n  let b: dyn kinds::Any = Own { x }\n  b\n}\n\n/// An empty list: only the descriptor differs.\nfn list() -> dyn kinds::Any {\n  let xs: List<Own> = []\n  let b: dyn kinds::Any = xs\n  b\n}\n";
    const MAIN: &str = "//! Compares.\n\nimport std::io\nimport std::set\n\nimport dynid::kinds\nimport dynid::left\nimport dynid::right\n\nfn main() {\n  let same = left::make(1) == right::make(1)\n  let other = left::make(1) == right::make(2)\n  let own = left::own(1) == right::own(1)\n  let list = left::list() == right::list()\n  let none: set::Set<dyn kinds::Any> = set::new()\n  let size = set::size(set::insert(set::insert(none, left::make(1)), right::make(1)))\n  io::println(\"{same} {other} {own} {list} {size}\")\n}\n";
    let tmp = FreshDir::create("cheby-build-dyn").unwrap();
    let root = package(tmp.path(), "dynid", MAIN);
    for (file, text) in [
        ("kinds.cheby", KINDS),
        ("left.cheby", SIDE),
        ("right.cheby", SIDE),
    ] {
        std::fs::write(root.join("src").join(file), text).unwrap();
    }
    let (out, exe) = built(&root, tmp.path(), "dynid");
    let cache = fresh_cache();
    let ran = cheby(&root, &["run"], &cache, &[]);
    let mut cmd = Command::new(&exe);
    cmd.current_dir(tmp.path());
    let exe_out = process::run(cmd, None, TIMEOUT).unwrap();
    assert_eq!(
        exe_out.stdout, "True False False False 1\n",
        "{}",
        exe_out.stderr
    );
    assert_same(&out, &exe_out, &ran);
}

/// The runtime's text symbols of an executable whose mangled names
/// `marked` accepts, leaving out an alias of other code: a symbol at an
/// address that an unmarked symbol has too, which the merge of identical
/// functions makes (such as a vector's growth for a type of the case code
/// that grows as another type's does).
fn runtime_functions_marked(exe: &Path, marked: impl Fn(&str) -> bool) -> Vec<String> {
    use object::read::{Object as _, ObjectSymbol as _};
    let bytes = std::fs::read(exe).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let text: Vec<(u64, &str)> = file
        .symbols()
        .filter(|s| s.kind() == object::SymbolKind::Text)
        .filter_map(|s| Some((s.address(), s.name().ok()?)))
        .collect();
    let unmarked: std::collections::BTreeSet<u64> = text
        .iter()
        .filter(|(_, name)| !marked(name))
        .map(|&(address, _)| address)
        .collect();
    let mut out: Vec<String> = text
        .iter()
        .filter(|&&(address, name)| {
            name.contains("13cheby_runtime") && marked(name) && !unmarked.contains(&address)
        })
        .map(|&(_, name)| name.to_owned())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Whether the mangled `name` names code of controlled cases: an item of
/// the runtime's `sched::case` or `timer::case_time` module, or one
/// generic over such an item. Both manglings spell those paths out as
/// `5sched4case` and `9case_time` where they write them in full, but a v0
/// name writes a path prefix it has written before as a back-reference
/// (`B<offset>_`), so `sched::case` after another `sched` item reads
/// `NtB<offset>_4case`: that form counts when the reference resolves to a
/// path whose last name is `sched`.
fn names_case_code(name: &str) -> bool {
    if name.contains("5sched4case") || name.contains("9case_time") {
        return true;
    }
    // A v0 name starts with `_R`, and with `__R` on Mach-O; its offsets
    // count from the byte after the `R`.
    let Some(body) = name.strip_prefix("_R").or_else(|| name.strip_prefix("__R")) else {
        return false;
    };
    let body = body.as_bytes();
    (0..body.len()).any(|at| {
        body.get(at) == Some(&b'B')
            && base62(body, at + 1).is_some_and(|(target, after)| {
                body.get(after..after + 5) == Some(&b"4case"[..])
                    && last_name(body, target, 0) == Some(&b"sched"[..])
            })
    })
}

/// A v0 base-62 number at `at` (`_` is 0, `<digits>_` is the digits'
/// value plus one): the number and the offset after its `_`.
fn base62(body: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut value: usize = 0;
    let mut digits = 0;
    let mut at = at;
    loop {
        let byte = *body.get(at)?;
        at += 1;
        let digit = match byte {
            b'_' => {
                return Some((if digits == 0 { 0 } else { value + 1 }, at));
            }
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'z' => byte - b'a' + 10,
            b'A'..=b'Z' => byte - b'A' + 36,
            _ => return None,
        };
        value = value.checked_mul(62)?.checked_add(usize::from(digit))?;
        digits += 1;
    }
}

/// The last name of the v0 path at `at`, for the three forms a module
/// path takes: a crate root (`C`), a nested path (`N`) and a
/// back-reference (`B`); `None` for any other form, or past a depth that
/// no real name reaches.
fn last_name(body: &[u8], at: usize, depth: usize) -> Option<&[u8]> {
    path_end(body, at, depth).map(|(name, _)| name)
}

/// [`last_name`] and the offset after the path.
fn path_end(body: &[u8], at: usize, depth: usize) -> Option<(&[u8], usize)> {
    if depth > 64 {
        return None;
    }
    match *body.get(at)? {
        b'C' => identifier(body, at + 1),
        b'N' => {
            let (_, after) = path_end(body, at + 2, depth + 1)?;
            identifier(body, after)
        }
        b'B' => {
            let (target, after) = base62(body, at + 1)?;
            let (name, _) = path_end(body, target, depth + 1)?;
            Some((name, after))
        }
        _ => None,
    }
}

/// A v0 identifier at `at`, with its optional disambiguator
/// (`s<base-62>`): its bytes and the offset after it.
fn identifier(body: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let mut at = at;
    if body.get(at) == Some(&b's') {
        at = base62(body, at + 1)?.1;
    }
    if body.get(at) == Some(&b'u') {
        at += 1;
    }
    let digits = body
        .get(at..)?
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    let length: usize = std::str::from_utf8(body.get(at..at + digits)?)
        .ok()?
        .parse()
        .ok()?;
    at += digits;
    if body.get(at) == Some(&b'_') {
        at += 1;
    }
    Some((body.get(at..at + length)?, at + length))
}

/// The back-reference form that the plain marks miss, taken from a dev
/// archive: a `Vec::from_iter` over a closure of `CaseInner::dissolve`,
/// which names `sched::fiber` first.
#[test]
fn case_code_names_include_back_references() {
    const V0: &str = "__RNvXNtNtCs6eGy9mWPo3p_5alloc3vec14spec_from_iterINtB4_3VecNtNtNtCseqIbKXk6vQi_\
        13cheby_runtime5sched5fiber8FiberRefEINtB2_12SpecFromIterBU_INtNtNtNtCsjSAAZcmtVt9_4core4iter\
        8adapters3map3MapINtNtB2h_6filter6FilterINtNtNtB2l_5slice4iter7IterMutNtNtBY_4case6MemberENC\
        NvMs1_B3T_NtB3T_9CaseInner8dissolve0ENCB4d_s_0EE9from_iterB10_";
    assert!(!V0.contains("5sched4case"));
    assert!(names_case_code(V0));
    // The same name with the reference pointing at `sched::fiber`.
    assert!(!names_case_code(
        &V0.replace("NtNtBY_4case", "NtNtBW_4case")
    ));
    assert!(names_case_code(
        "_RNvNtNtCseqIbKXk6vQi_13cheby_runtime5sched4case7closing"
    ));
    assert!(names_case_code(
        "_ZN13cheby_runtime5sched5timer9case_time8CaseTime4fire17h0123456789abcdefE"
    ));
    assert!(!names_case_code(
        "_RNvMNtNtCseqIbKXk6vQi_13cheby_runtime5sched5fiberNtB2_8FiberRef4case"
    ));
}

/// Builds the package at `root` and asserts that its executable holds no
/// code of controlled cases, and holds the scheduler's workers, so the
/// symbol table was read.
fn assert_no_case_code(root: &Path, tmp: &Path, name: &str) {
    let (_, exe) = built_with_symbols(root, tmp, name);
    let scheduler = runtime_functions_marked(&exe, |symbol| symbol.contains("5sched6worker"));
    assert!(
        !scheduler.is_empty(),
        "{name}: no function of the scheduler's workers"
    );
    let case = runtime_functions_marked(&exe, names_case_code);
    assert!(case.is_empty(), "{name}: {case:#?}");
}

/// D-2092: an executable that does not use `std::property` links none of
/// the code of controlled cases. 001's executable holds no function of
/// the runtime's `sched::case` module, none of the case's time
/// (`timer::case_time`) and no drop of a case object, which the rest of
/// the runtime reaches only through the table that `sys_case_begin`
/// installs; its scheduler is there, so the symbol table was read.
///
/// The test reads symbol names (D-2236). LLVM merges identical functions
/// when it compiles the runtime, so a generic instantiation that only case
/// code uses can lend its name to a function that every program links,
/// and a symbol alone at its address then reads as case code. When that
/// happens, the case-only type is made to differ in layout, as
/// `#[repr(align(16))]` on the network's `Pair` does, with a comment that
/// says why: changing the type is cheaper than changing the test, which
/// must keep telling linked case code apart from common code. A symbol at
/// an address that common code's symbol shares is left out already
/// ([`runtime_functions_marked`]).
#[test]
fn build_links_no_case_code_without_property() {
    let tmp = FreshDir::create("cheby-build-no-case").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    assert_no_case_code(&root, tmp.path(), "hello_world");
}

/// A program that reaches the kernels a case changes: fibers, scopes,
/// channels, selectors with a timer arm, sleeps, timeouts and clocks,
/// children and `process::exit`, files, sockets and logs. Its sockets reach
/// every kernel of `std::net` but the TLS connect, `accept`, `read_bytes`
/// and `shutdown_write` included, each of which serves a case's network
/// too (D-2092, D-2222).
const KERNELS_MAIN: &str = "//! Reaches the kernels of fibers, channels, selectors, time, children,\n//! files, sockets and logs, with no property.\n\nimport std::bytes\nimport std::channel\nimport std::duration\nimport std::fiber\nimport std::file\nimport std::io\nimport std::log\nimport std::net\nimport std::process\nimport std::result\nimport std::selector\nimport std::time\n\n/// Spawns, yields, joins and cancels in a scope, over a channel.\nfn fibers() -> Result<Int, fiber::Panic> {\n  let (tx, rx) = channel::new(1)\n  fiber::scope(fn(owner) {\n    let sender = fiber::spawn(owner, fn() { channel::send(tx, 1) })\n    fiber::yield_now()\n    let _ = fiber::join(sender)\n    let got = channel::receive(rx)\n    fiber::cancel(owner)\n    case got {\n      Ok(n) => n\n      Err(_) => 0\n    }\n  })\n}\n\n/// Waits on a channel and a timer arm, times a sleep out and reads the\n/// clock.\nfn timers() -> Bool {\n  let (_, rx): (channel::Sender<Int>, channel::Receiver<Int>) = channel::new(0)\n  let picked = selector::new()\n    |> selector::receive(_, rx, fn(_) { False })\n    |> selector::after(_, duration::milliseconds(1), fn() { True })\n    |> selector::select\n  let slept = fiber::timeout(duration::milliseconds(1), fn() { time::sleep(duration::hours(1)) })\n  let _ = time::now()\n  case slept {\n    Ok(_) => False\n    Err(_) => picked\n  }\n}\n\n/// Writes, reads and removes a file.\nfn files() -> Result<Nil, io::Error> {\n  file::with_temp_dir(fn(dir) {\n    let path = \"{dir}/note.txt\"\n    use _ <- result::try(file::with_create(path, fn(handle) { file::write_line(handle, \"hi\") }))\n    use line <- result::try(file::with_open(path, file::read_line))\n    io::println(\"{line:?}\")\n    file::remove_file(path)\n  })\n}\n\n/// Connects to a listener of its own, accepts the connection, writes to it,\n/// shuts its writing side and reads what it wrote.\nfn sockets() -> Result<Nil, io::Error> {\n  use listener <- result::try(net::listen(\"127.0.0.1\", 0))\n  let port = net::local_port(listener)\n  use connection <- result::try(net::connect(\"127.0.0.1\", port))\n  use accepted <- result::try(net::accept(listener))\n  use _ <- result::try(net::write_bytes(connection, bytes::from_string(\"hi\")))\n  use _ <- result::try(net::shutdown_write(connection))\n  use _ <- result::try(net::read_bytes(accepted, 2))\n  use _ <- result::try(net::close(accepted))\n  use _ <- result::try(net::close(connection))\n  net::close_listener(listener)\n}\n\nfn main() {\n  log::info(\"start\")\n  let counted = fibers()\n  let timed = timers()\n  io::println(\"{counted:?} {timed}\")\n  let ran = process::run(process::command(\"true\", []))\n  let wrote = files()\n  let talked = sockets()\n  case (ran, wrote, talked) {\n    (Ok(_), Ok(_), Ok(_)) => Nil\n    _ => process::exit(1)\n  }\n}\n";

/// D-2092 for every module whose kernels decide or keep time inside a
/// case: a program that reaches them, and the examples of fibers,
/// supervisors, contexts, logs and children, none of which uses
/// `std::property`, link no code of controlled cases either. A merged
/// instantiation that would fail it is handled by D-2236, as
/// [`build_links_no_case_code_without_property`] says.
#[test]
fn build_links_no_case_code_from_any_kernel() {
    let tmp = FreshDir::create("cheby-build-no-case-kernels").unwrap();
    let mut roots = vec![(
        package_with(
            tmp.path(),
            "kernels",
            &[
                "net-connect",
                "net-listen",
                "file-read",
                "file-write",
                "process",
            ],
            KERNELS_MAIN,
        ),
        String::from("kernels"),
    )];
    for example in [
        "013_dining_philosophers",
        "019_supervisor",
        "031_web_scraper",
        "033_request_context",
        "034_logging",
        "036_process",
    ] {
        let root = tmp.path().join(example);
        copy_dir(&examples().join(example), &root);
        roots.push((root, example.to_owned()));
    }
    std::thread::scope(|threads| {
        for (root, name) in &roots {
            threads.spawn(|| assert_no_case_code(root, tmp.path(), name));
        }
    });
}

/// A property whose cases spawn a fiber that sleeps, run from `main`.
const PROPERTY_MAIN: &str = "//! A property whose cases spawn a fiber that sleeps, run from `main`.\n\nimport std::duration\nimport std::fiber\nimport std::gen\nimport std::io\nimport std::property\nimport std::time\n\n/// Every case spawns a fiber that sleeps `n` hours, and joins it.\nfn sleeps() {\n  use n <- property::for_all(gen::int_between(0, 9))\n  let joined = fiber::scope(fn(owner) {\n    let sleeper = fiber::spawn(owner, fn() {\n      time::sleep(duration::hours(n))\n      n\n    })\n    fiber::join(sleeper)\n  })\n  assert joined == Ok(n)\n}\n\nfn main() {\n  sleeps()\n  io::println(\"every case joined its sleeper\")\n}\n";

/// D-2092's other side: an executable that uses `std::property` with
/// fibers and timers reaches the case code through the table, links it,
/// and runs as `cheby run` does.
#[test]
fn build_links_case_code_with_property() {
    let tmp = FreshDir::create("cheby-build-case").unwrap();
    let root = package(tmp.path(), "sleepers", PROPERTY_MAIN);
    let (build, exe) = built_with_symbols(&root, tmp.path(), "sleepers");
    let case = runtime_functions_marked(&exe, names_case_code);
    assert!(!case.is_empty(), "no code of controlled cases");
    let ran = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(
        ran.stdout, "every case joined its sleeper\n",
        "{}",
        ran.stderr
    );
    assert_eq!(ran.status, Some(0));
    let cache = fresh_cache();
    let run = cheby(&root, &["run"], &cache, &[]);
    assert_same(&build, &ran, &run);
}

/// A property, and a listener outside it, run from `main`.
const PROPERTY_NET_MAIN: &str = "//! A property, and a listener outside it, run from `main`.\n\nimport std::gen\nimport std::io\nimport std::net\nimport std::property\nimport std::result\n\n/// Every case adds two numbers in either order.\nfn adds() {\n  use n <- property::for_all(gen::int_between(0, 9))\n  assert n + 1 == 1 + n\n}\n\n/// Listens on a port the system chooses and closes the listener.\nfn listens() -> Result<Nil, io::Error> {\n  use listener <- result::try(net::listen(\"127.0.0.1\", 0))\n  net::close_listener(listener)\n}\n\nfn main() {\n  adds()\n  case listens() {\n    Ok(_) => io::println(\"listened\")\n    Err(_) => io::println(\"did not listen\")\n  }\n}\n";

/// D-2092 and D-2222 seen from the other side: an executable that uses
/// `std::property` and `std::net` links the case's simulated network,
/// `sched::case::net`, which only the table of the case code reaches, so the
/// marks of [`names_case_code`] cover it, with the module's own name in its
/// symbols.
#[test]
fn build_links_case_network_with_property() {
    let tmp = FreshDir::create("cheby-build-case-net").unwrap();
    let root = package_with(tmp.path(), "listener", &["net-listen"], PROPERTY_NET_MAIN);
    let (_, exe) = built_with_symbols(&root, tmp.path(), "listener");
    let network = runtime_functions_marked(&exe, |name| {
        names_case_code(name) && name.contains("4case3net")
    });
    assert!(!network.is_empty(), "no code of a case's network");
}

/// A platform other than the host's.
fn other_platform() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-x86_64"
    } else {
        "linux-aarch64"
    }
}

/// The host's own platform.
fn host_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// `--platform` with the host's name writes to `build/<platform>/` the
/// executable that a build without it writes to `build/native/` (D-2475,
/// D-2570), also for a module path, and `-o` names the file in both.
// @decisions: D-2475, D-2570
#[test]
fn build_for_the_hosts_platform() {
    let tmp = FreshDir::create("cheby-build-platform").unwrap();
    let root = package(
        tmp.path(),
        "app",
        "//! Prints from the root module.\n\nimport std::io\n\nfn main() {\n  io::println(\"root\")\n}\n",
    );
    std::fs::write(
        root.join("src/tool.cheby"),
        "//! Prints from a tool.\n\nimport std::io\n\nfn main() {\n  io::println(\"tool\")\n}\n",
    )
    .unwrap();
    let cache = fresh_cache();
    let host = host_platform();
    let suffix = std::env::consts::EXE_SUFFIX;
    for (args, file, text) in [
        (&["build"][..], "app", "root\n"),
        (&["build", "app::tool"][..], "app-tool", "tool\n"),
    ] {
        let mut named = args.to_vec();
        named.extend(["--platform", &host]);
        for args in [args, &named] {
            let out = cheby(&root, args, &cache, &[]);
            assert_eq!(out.status, Some(0), "{}", out.stderr);
            assert_eq!((out.stdout.as_str(), out.stderr.as_str()), ("", ""));
        }
        let native = root.join(format!("build/native/{file}{suffix}"));
        let platform = root.join(format!("build/{host}/{file}{suffix}"));
        let ran = process::run(Command::new(&platform), None, TIMEOUT).unwrap();
        assert_eq!(ran.stdout, text);
        assert!(std::fs::read(native).unwrap() == std::fs::read(platform).unwrap());
    }
    let out = cheby(
        &root,
        &["build", "--platform", &host, "-o", "out/x"],
        &cache,
        &[],
    );
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    assert!(root.join("out/x").is_file());
}

/// The tool errors of `--platform`: an unknown name, which lists the five;
/// `--target js` and a package without `native` (D-2569); and a platform whose
/// runtime this `cheby` lacks (D-3184). Nothing is written.
// @decisions: D-2475, D-2569, D-3184
#[test]
fn build_platform_errors() {
    let tmp = FreshDir::create("cheby-build-platform-errors").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let cache = fresh_cache();
    let other = other_platform();
    let packs = tmp.path().join("packs");
    let env = [("CHEBY_PACKS", packs.to_str().unwrap())];
    let out = cheby(&root, &["build", "--platform", "macos-x86_64"], &cache, &[]);
    assert_eq!(out.status, Some(2));
    assert!(
        out.stderr.contains(
            "[possible values: macos-aarch64, linux-x86_64, linux-aarch64, windows-x86_64, \
             windows-aarch64]"
        ),
        "{}",
        out.stderr
    );
    let out = cheby(
        &root,
        &["build", "--platform", other, "--target", "js"],
        &cache,
        &[],
    );
    assert_eq!(out.status, Some(1));
    assert_eq!(out.stderr, "error: `--platform` needs `--target native`\n");
    // A platform means `native`, so the flags of `js` do not go with it.
    let out = cheby(
        &root,
        &["build", "--platform", other, "--bundle"],
        &cache,
        &[],
    );
    assert_eq!(out.status, Some(1));
    assert_eq!(out.stderr, "error: `--bundle` needs `--target js`\n");
    let out = cheby(&root, &["build", "--platform", other], &cache, &env);
    assert_eq!(out.status, Some(1));
    assert_eq!(
        out.stderr,
        format!(
            "error: `{}`, which CHEBY_PACKS names, has no runtime for `{other}`: there is no \
             `{other}/libcheby_rt_exe.a`\n",
            packs.display()
        )
    );
    let js = package_files(
        tmp.path(),
        "targets = [\"js\"]\n",
        &[("main.cheby", "//! Does nothing.\n\nfn main() {\n  Nil\n}\n")],
    );
    let out = cheby(&js, &["build", "--platform", other], &cache, &env);
    assert_eq!(out.status, Some(1));
    assert_eq!(out.stderr, "error: the package does not target `native`\n");
    assert!(!root.join("build").exists() && !js.join("build").exists());
}

/// An archive of another platform that this `cheby`'s runtime sources did not
/// make is refused: the host's own is one, under the other's name (D-3183).
// @decisions: D-3183
#[test]
fn build_platform_checks_the_archive() {
    let tmp = FreshDir::create("cheby-build-platform-stale").unwrap();
    let root = tmp.path().join("hello_world");
    copy_dir(&example_001(), &root);
    let other = other_platform();
    let packs = tmp.path().join("packs");
    std::fs::create_dir_all(packs.join(other)).unwrap();
    let own = Path::new(CHEBY).parent().unwrap().join(if cfg!(windows) {
        "cheby_rt_exe.lib"
    } else {
        "libcheby_rt_exe.a"
    });
    std::fs::copy(own, packs.join(other).join("libcheby_rt_exe.a")).unwrap();
    let out = cheby(
        &root,
        &["build", "--platform", other],
        &fresh_cache(),
        &[("CHEBY_PACKS", packs.to_str().unwrap())],
    );
    assert_eq!(out.status, Some(1));
    assert!(out.stderr.contains("cheby_rt_id$"), "{}", out.stderr);
    assert!(!root.join("build").exists());
}

/// Native code is built for the host only (D-2477): `--platform` for another
/// one is a tool error in a package with C sources or `libraries`, its own or
/// a dependency's, before the C compiler starts, in a library as in a
/// program. For the host's own platform it is built.
// @decisions: D-2477, D-3186
#[test]
fn build_native_code_for_another_platform() {
    let tmp = FreshDir::create("cheby-build-platform-native").unwrap();
    let other = other_platform();
    let main = "//! Does nothing.\n\nfn main() {\n  Nil\n}\n";
    let make = |name: &str, extra: &str| {
        let root = package(tmp.path(), name, main);
        let manifest = root.join("cheby.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text + extra).unwrap();
        root
    };
    let sources = "\n[native]\nsources = [\"c/twice.c\"]\n";
    let with_sources = make("has_c", sources);
    let with_libraries = make("has_libraries", "\n[native]\nlibraries = [\"m\"]\n");
    let library = make("lib_c", &format!("kind = \"library\"\n{sources}"));
    std::fs::write(library.join("src/main.cheby"), "//! Nothing.\n").unwrap();
    let user = make(
        "user",
        "\n[dependencies]\nlib_c = { path = \"../lib_c\" }\n",
    );
    let plain = make("plain", "\n[native]\nsources = []\n");
    for root in [&with_sources, &library] {
        std::fs::create_dir_all(root.join("c")).unwrap();
        std::fs::write(root.join("c/twice.c"), "#error never compiled here\n").unwrap();
    }
    let cache = fresh_cache();
    // The archive comes first, so one with the other platform's ID is there.
    let packs = made_pack(tmp.path(), other);
    let env = [("CHEBY_PACKS", packs.to_str().unwrap())];
    for (root, name) in [
        (&with_sources, "has_c"),
        (&with_libraries, "has_libraries"),
        (&library, "lib_c"),
        (&user, "lib_c"),
    ] {
        let out = cheby(root, &["build", "--platform", other], &cache, &env);
        assert_eq!(out.status, Some(1), "{name}");
        assert_eq!(
            out.stderr,
            format!(
                "error: package `{name}` has native code, which is built only for the platform \
                 that `cheby` runs on, not for `{other}`\n"
            )
        );
    }
    // An empty table is no native code: this one fails in the link, since the
    // archive has no runtime.
    let out = cheby(&plain, &["build", "--platform", other], &cache, &env);
    assert!(!out.stderr.contains("has native code"), "{}", out.stderr);
}

/// A pack directory whose archive for the Linux platform `other` defines the
/// runtime ID's symbol and nothing else.
fn made_pack(dir: &Path, other: &str) -> PathBuf {
    let triple = match other {
        "linux-aarch64" => "aarch64-unknown-linux-gnu",
        _ => "x86_64-unknown-linux-gnu",
    };
    let symbol = cheby_runtime::abi::sym::runtime_id_symbol(triple).unwrap();
    let packs = dir.join("packs");
    std::fs::create_dir_all(packs.join(other)).unwrap();
    // A member's header, then the index: its count, one offset and the name.
    let mut index = 1_u32.to_be_bytes().to_vec();
    index.extend(0_u32.to_be_bytes());
    index.extend(symbol.as_bytes());
    index.push(0);
    if !index.len().is_multiple_of(2) {
        index.push(b'\n');
    }
    let mut bytes = b"!<arch>\n".to_vec();
    bytes.extend(
        format!(
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            "/",
            0,
            0,
            0,
            0,
            index.len()
        )
        .bytes(),
    );
    bytes.extend(index);
    std::fs::write(packs.join(other).join("libcheby_rt_exe.a"), bytes).unwrap();
    packs
}
