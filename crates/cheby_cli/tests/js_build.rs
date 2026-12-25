//! `cheby build --target js` and `cheby run --target js` end to end: the
//! built binary, with a JS host and with stand-ins for other hosts on `PATH`
//! (D-2252, D-2255, D-2260).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TMP: &str = env!("CARGO_TARGET_TMPDIR");
const TIMEOUT: Duration = Duration::from_secs(120);

const MAIN: &str = "//! Says what it was given.

import std::env
import std::io

const limits: List<Float> = [1.0, 0.1, -0.0]

fn main() -> Result<Nil, String> {
  let args = env::args()
  let name = env::program_name()
  io::println(\"{name} {args:?} {limits:?}\")
  case args {
    [] => Ok(Nil)
    _ => Err(\"no arguments, please\")
  }
}
";

/// A package `app` with a cache of its own.
struct Fixture {
    work: FreshDir,
    cache: HarnessCache,
}

#[expect(clippy::unwrap_used, reason = "a test helper")]
impl Fixture {
    fn new() -> Self {
        let parent = Path::new(TMP).join("js_build");
        std::fs::create_dir_all(&parent).unwrap();
        let work = FreshDir::create_in(&parent, "work").unwrap();
        let fixture = Self {
            work,
            cache: HarnessCache::create("js_build").unwrap(),
        };
        std::fs::create_dir_all(fixture.app().join("src")).unwrap();
        let manifest = "name = \"app\"\nversion = \"0.1.0\"\n";
        std::fs::write(fixture.app().join("cheby.toml"), manifest).unwrap();
        std::fs::write(fixture.app().join("src/main.cheby"), MAIN).unwrap();
        fixture
    }

    fn app(&self) -> PathBuf {
        self.work.path().join("app")
    }

    /// Runs `cheby args`, with `path` as `PATH` if one is given.
    fn cheby(&self, args: &[&str], path: Option<&str>) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        cmd.arg("--color=never").args(args).current_dir(self.app());
        self.cache.apply(&mut cmd);
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        process::run(cmd, None, TIMEOUT).unwrap()
    }

    /// A directory whose only program `name` is the shell script `script`.
    #[cfg(unix)]
    fn host(&self, name: &str, script: &str) -> String {
        let dir = self.work.path().join("bin");
        std::fs::create_dir_all(&dir).unwrap();
        process::shell_script(&dir.join(name), &format!("#!/bin/sh\n{script}\n")).unwrap();
        dir.to_str().unwrap().to_owned()
    }
}

/// The host that runs the programs, if this machine has it.
#[expect(clippy::unwrap_used, reason = "a test helper")]
fn host() -> Option<JsHost> {
    JsHost::from_env()
        .unwrap()
        .inspect_err(|reason| eprintln!("skipped: {reason}"))
        .ok()
}

fn parts(out: &RunOutput) -> (&str, &str, Option<i32>) {
    (out.stdout.as_str(), out.stderr.as_str(), out.status)
}

/// A program gives on node what it gives on native: its output, its
/// arguments, its name, its constants and its exit status.
#[test]
fn a_program_runs_as_on_native() {
    let Some(host) = host() else {
        return;
    };
    let on_js = ["run", "--target", "js", "--host", host.name()];
    let fixture = Fixture::new();
    for args in [&[][..], &["--", "a", "--b"]] {
        let native = fixture.cheby(&[&["run"][..], args].concat(), None);
        let js = fixture.cheby(&[&on_js[..], args].concat(), None);
        assert_eq!(parts(&js), parts(&native));
        assert!(js.stdout.starts_with("app ["), "{}", js.stdout);
        assert_eq!(js.status, Some(i32::from(!args.is_empty())));
    }
    assert!(!fixture.app().join("build").exists());
}

/// D-2260: a host that is not on `PATH` is a tool error.
#[test]
fn a_missing_host_is_an_error() {
    let fixture = Fixture::new();
    let empty = fixture.work.path().join("empty").display().to_string();
    let out = fixture.cheby(&["run", "--target", "js"], Some(&empty));
    let error = "error: there is no `node` on `PATH`; `--target js` needs Node 24 or later\n";
    assert_eq!(parts(&out), ("", error, Some(1)));
}

/// D-2260: `--host` chooses the program on `PATH`, which must be new enough.
/// Windows starts no script by the name of a program, so no stand-in there.
#[cfg(unix)]
#[test]
fn the_host_is_looked_up_and_its_version_checked() {
    let fixture = Fixture::new();
    let node = ["run", "--target", "js"];
    let bun = ["run", "--target", "js", "--host", "bun"];
    let error = |args: &[&str], path: &str| {
        let out = fixture.cheby(args, Some(path));
        assert_eq!((out.stdout.as_str(), out.status), ("", Some(1)));
        out.stderr
    };
    let old = fixture.host("node", "echo v22.9.0");
    assert_eq!(
        error(&node, &old),
        "error: `node` on `PATH` is v22.9.0; `--target js` needs Node 24 or later\n"
    );
    let old = fixture.host("bun", "echo 1.3.14");
    assert_eq!(
        error(&bun, &old),
        "error: `bun` on `PATH` is 1.3.14; `--target js` needs Bun 1.4 or later\n"
    );
    let odd = fixture.host("bun", "exit 3");
    assert_eq!(
        error(&bun, &odd),
        "error: `bun --version` gave no version; `--target js` needs Bun 1.4 or later\n"
    );
    // The host gets the program's start file and the arguments.
    let script = "if [ \"$1\" = --version ]; then echo 1.4.0; else \
                  echo \"${1##*/} $2 $CHEBY_PROGRAM_NAME\"; exit 7; fi";
    let new = fixture.host("bun", script);
    let out = fixture.cheby(&[&bun[..], &["--", "x"]].concat(), Some(&new));
    assert_eq!(parts(&out), ("main.mjs x app\n", "", Some(7)));
}

/// What has no meaning on the other target is a tool error.
#[test]
fn flags_of_the_other_target_are_errors() {
    let fixture = Fixture::new();
    let cases: [(&[&str], &str); 5] = [
        (&["run", "--host", "bun"], "`--host` needs `--target js`"),
        (&["build", "--bundle"], "`--bundle` needs `--target js`"),
        (
            &["build", "--source-maps"],
            "`--source-maps` needs `--target js`",
        ),
        (
            &["build", "--target", "js", "--minify"],
            "`--minify` needs `--bundle`",
        ),
        (
            &["run", "--target", "js", "--reuse-report"],
            "`--reuse-report` needs the `native` target: `js` reuses nothing in place",
        ),
    ];
    for (args, message) in cases {
        let out = fixture.cheby(args, None);
        let error = format!("error: {message}\n");
        assert_eq!(parts(&out), ("", error.as_str(), Some(1)), "{args:?}");
    }
}

/// D-2255: a build replaces an earlier one, and no other directory.
#[test]
fn a_build_replaces_only_a_build() {
    let Some(host) = host() else {
        return;
    };
    let fixture = Fixture::new();
    let build = ["build", "--target", "js"];
    let run = |file: &str| {
        let mut cmd = Command::new(host.name());
        cmd.arg(fixture.app().join(file));
        process::run(cmd, None, TIMEOUT).unwrap()
    };
    // A built program is named by the path of its entry file (D-2274).
    let said = |file: &str| {
        // As the system writes it, with one kind of separator.
        let path: PathBuf = fixture.app().join(file).components().collect();
        format!("{} [] [1.0, 0.1, -0.0]\n", path.display())
    };
    for _ in 0..2 {
        assert_eq!(parts(&fixture.cheby(&build, None)), ("", "", Some(0)));
    }
    let out = run("build/js/app/main.mjs");
    let expected = said("build/js/app/main.mjs");
    assert_eq!(parts(&out), (expected.as_str(), "", Some(0)));

    // A build that fails leaves the one before it.
    std::fs::write(
        fixture.app().join("src/main.cheby"),
        "//! No.\n\nfn main() {\n  x\n}\n",
    )
    .unwrap();
    assert_eq!(fixture.cheby(&build, None).status, Some(1));
    assert_eq!(run("build/js/app/main.mjs").status, Some(0));
    std::fs::write(fixture.app().join("src/main.cheby"), MAIN).unwrap();

    let out = fixture.cheby(&[&build[..], &["-o", "src"]].concat(), None);
    assert_eq!(out.status, Some(1));
    assert!(out.stderr.starts_with("error: "), "{}", out.stderr);
    assert!(fixture.app().join("src/main.cheby").exists());

    let bundle = [
        &build[..],
        &["--bundle", "--minify", "--release", "-o", "one.mjs"],
    ]
    .concat();
    assert_eq!(parts(&fixture.cheby(&bundle, None)), ("", "", Some(0)));
    assert_eq!(run("one.mjs").stdout, said("one.mjs"));
}
