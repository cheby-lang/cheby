//! `--watch` end to end (D-3289 to D-3293): `cheby check`, `cheby run` and
//! `cheby test` run again after an edit, stop a program that still runs, and
//! end with Ctrl-C.
//!
//! Each test waits for a text that the watcher or the program writes, never
//! for a fixed time, before it edits a file or sends a signal. The one
//! exception waits to see that nothing happens. Every package gets a fresh
//! `CHEBY_CACHE` of its own (D-1128).
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step or a step past its bound fails the test"
)]

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::process::{interrupt, interruptible, scaled_timeout};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");

/// Ends once the source changes, or, in a program that runs, never.
const WAITS: &str = "import std::duration
import std::io
import std::process
import std::time

fn main() {
  let waited = process::until_interrupted(fn() {
    io::println(\"serving one\")
    time::sleep(duration::hours(1))
  })
  case waited {
    Ok(_) => io::println(\"slept\")
    Err(_) => io::println(\"closed\")
  }
}
";

/// Goes on after it was interrupted.
const STAYS: &str = "import std::duration
import std::io
import std::process
import std::time

fn main() {
  let _ = process::until_interrupted(fn() {
    io::println(\"serving\")
    time::sleep(duration::hours(1))
  })
  io::println(\"staying\")
  time::sleep(duration::hours(1))
}
";

fn prints(text: &str) -> String {
    format!("import std::io\n\nfn main() {{\n  io::println(\"{text}\")\n}}\n")
}

/// Package directories next to each other, `app` among them.
struct Files {
    dir: FreshDir,
    cache: FreshDir,
}

impl Files {
    fn new(files: &[(&str, &str)]) -> Self {
        let made = Self {
            dir: FreshDir::create("cli-watch").unwrap(),
            cache: FreshDir::create("cli-watch-cache").unwrap(),
        };
        for (path, text) in files {
            made.write(path, text);
        }
        made
    }

    /// The package `app` with `main` as its root module.
    fn app(main: &str) -> Self {
        Self::new(&[
            ("app/cheby.toml", "name = \"app\"\nversion = \"0.1.0\"\n"),
            ("app/src/main.cheby", main),
        ])
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(CHEBY);
        command
            .arg("--color=never")
            .args(args)
            .current_dir(self.dir.path().join("app"))
            .env(CACHE_ENV, self.cache.path())
            .env("NO_COLOR", "1");
        command
    }

    /// Starts `cheby` with `args` in `app`.
    fn watch(&self, args: &[&str]) -> Watcher {
        Watcher::start(self.command(args))
    }

    /// The status and the standard error of `cheby` with `args`.
    fn fails(&self, args: &[&str]) -> (Option<i32>, String) {
        let out = self.command(args).stdin(Stdio::null()).output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

/// A `cheby` that watches, with all it and its runs have written. It is
/// stopped when the test ends.
struct Watcher {
    child: Child,
    written: Arc<Mutex<String>>,
    /// Up to where the test has read.
    read: usize,
}

impl Watcher {
    fn start(mut command: Command) -> Self {
        interruptible(&mut command);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            // A group of its own, as a shell gives a command, so that a test
            // can send it Ctrl-C.
            command.process_group(0);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let written = Arc::new(Mutex::new(String::new()));
        collect(child.stdout.take().unwrap(), &written);
        collect(child.stderr.take().unwrap(), &written);
        Self {
            child,
            written,
            read: 0,
        }
    }

    /// Waits for `text` after what was waited for before.
    fn sees(&mut self, text: &str) {
        let start = Instant::now();
        let limit = scaled_timeout(Duration::from_secs(120)).unwrap();
        loop {
            let written = self.written.lock().unwrap().clone();
            let rest = written.get(self.read..).unwrap();
            if let Some(at) = rest.find(text) {
                self.read = self.read.saturating_add(at).saturating_add(text.len());
                return;
            }
            assert!(
                start.elapsed() < limit,
                "no `{text}` after byte {} of:\n{written}",
                self.read
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What came after the text that was waited for last.
    fn rest(&self) -> String {
        let written = self.written.lock().unwrap();
        written.get(self.read..).unwrap().to_owned()
    }

    /// Waits for the watcher's end and gives its status.
    fn status(&mut self) -> Option<i32> {
        let start = Instant::now();
        let limit = scaled_timeout(Duration::from_secs(60)).unwrap();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            assert!(start.elapsed() < limit, "the watcher goes on");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Sends `signal` to the watcher's group, as a terminal sends Ctrl-C.
    #[cfg(unix)]
    fn signal_group(&self, signal: &str) {
        let sent = Command::new("sh")
            .args(["-c", &format!("kill -{signal} -{}", self.child.id())])
            .status()
            .unwrap();
        assert!(sent.success());
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // The run with it, also after the watcher ended.
            let _ = Command::new("sh")
                .args(["-c", &format!("kill -KILL -{} 2>&1", self.child.id())])
                .output();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Appends what `stream` gives to `written`.
fn collect(mut stream: impl Read + Send + 'static, written: &Arc<Mutex<String>>) {
    let written = Arc::clone(written);
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(len) = stream.read(&mut buffer) {
            if len == 0 {
                return;
            }
            let text = String::from_utf8_lossy(buffer.get(..len).unwrap()).into_owned();
            written.lock().unwrap().push_str(&text);
        }
    });
}

// @decisions: D-3289, D-3293
#[test]
fn check_runs_again_after_an_edit() {
    let files = Files::app("fn main() {\n  missing\n}\n");
    let mut watcher = files.watch(&["check", "--watch"]);
    watcher.sees("error[");
    watcher.sees("note: watching for changes (exit status 1)\n");
    files.write("app/src/main.cheby", &prints("fine"));
    watcher.sees("note: src/main.cheby changed, running again\n");
    watcher.sees("note: watching for changes (exit status 0)\n");
    // A module in a directory that is new.
    files.write(
        "app/src/deep/down.cheby",
        "fn broken() -> Int {\n  \"\"\n}\n",
    );
    watcher.sees("note: src/deep/down.cheby changed, running again\n");
    watcher.sees("note: watching for changes (exit status 1)\n");
    // A manifest that is gone is an error of the run, not the watcher's end.
    std::fs::remove_file(files.dir.path().join("app/cheby.toml")).unwrap();
    watcher.sees("note: cheby.toml changed, running again\n");
    watcher.sees("note: watching for changes (exit status 1)\n");
}

// @decisions: D-3290
#[test]
fn a_save_without_an_edit_runs_again() {
    let files = Files::app(&prints("hello"));
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("hello\n");
    watcher.sees("(exit status 0)\n");
    files.write("app/src/main.cheby", &prints("hello"));
    watcher.sees("changed, running again\n");
    watcher.sees("hello\n");
}

// @decisions: D-3290
#[test]
fn what_a_run_writes_or_reads_itself_starts_none() {
    let files = Files::app(
        "import std::gen
import std::property

test \"small\" {
  property::check(fn() {
    let n = property::draw(gen::int())
    assert n < 10
  })
}

fn main() {
  Nil
}
",
    );
    let mut watcher = files.watch(&["test", "--watch"]);
    watcher.sees("note: watching for changes (exit status 1)\n");
    // The run kept the failing case beside the manifest.
    assert!(files.dir.path().join("app/cheby.failures").exists());
    files.write("app/data.txt", "read by the program");
    files.write("app/src/notes.txt", "no source");
    // Ten times as long as the watcher waits for more events.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(watcher.rest(), "");
    files.write(
        "app/src/main.cheby",
        "test \"fine\" {\n  assert 1 == 1\n}\n\nfn main() {\n  Nil\n}\n",
    );
    watcher.sees("note: watching for changes (exit status 0)\n");
}

// @decisions: D-3290
#[test]
fn a_dependency_read_in_place_is_watched() {
    let files = Files::new(&[
        (
            "units/cheby.toml",
            "name = \"units\"\nversion = \"1.0.0\"\nkind = \"library\"\n",
        ),
        (
            "units/src/main.cheby",
            "pub fn name() -> String {\n  \"metre\"\n}\n",
        ),
        (
            "app/cheby.toml",
            "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nunits = { path = \"../units\" }\n",
        ),
        (
            "app/src/main.cheby",
            "import std::io\n\nimport units\n\nfn main() {\n  io::println(units::name())\n}\n",
        ),
    ]);
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("metre\n");
    watcher.sees("note: watching for changes");
    files.write(
        "units/src/main.cheby",
        "pub fn name() -> String {\n  \"second\"\n}\n",
    );
    watcher.sees("changed, running again\n");
    watcher.sees("second\n");
}

// @decisions: D-3289, D-3290
#[test]
fn a_single_file_is_watched_alone() {
    let files = Files::new(&[("app/probe.cheby", &prints("one")), ("app/other.cheby", "")]);
    let mut watcher = files.watch(&["run", "probe.cheby", "--watch"]);
    watcher.sees("one\n");
    watcher.sees("note: watching for changes (exit status 0)\n");
    files.write("app/other.cheby", "fn");
    // As many editors save: a new file takes the place of the old one.
    files.write("app/probe.cheby.new", &prints("two"));
    std::fs::rename(
        files.dir.path().join("app/probe.cheby.new"),
        files.dir.path().join("app/probe.cheby"),
    )
    .unwrap();
    watcher.sees("note: probe.cheby changed, running again\n");
    watcher.sees("two\n");
}

// @decisions: D-3291
#[test]
fn an_edit_stops_a_program_that_runs() {
    let files = Files::app(WAITS);
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("serving one\n");
    files.write("app/src/main.cheby", &WAITS.replace("one", "two"));
    watcher.sees("closed\n");
    watcher.sees("note: src/main.cheby changed, running again\n");
    watcher.sees("serving two\n");
    // Ends the program, which on Windows would outlive the test.
    files.write("app/src/main.cheby", &prints("done"));
    watcher.sees("closed\n");
    watcher.sees("done\n");
}

// @decisions: D-3291
#[test]
fn a_program_that_stays_is_killed() {
    let files = Files::app(STAYS);
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("serving\n");
    files.write("app/src/main.cheby", &prints("next"));
    watcher.sees("staying\n");
    let start = Instant::now();
    watcher.sees("next\n");
    assert!(start.elapsed() > Duration::from_secs(4), "killed too early");
}

// @decisions: D-3291
#[test]
fn ctrl_c_ends_a_watcher_that_waits() {
    let files = Files::app(&prints("hello"));
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("note: watching for changes (exit status 0)\n");
    interrupt(&watcher.child, "INT").unwrap();
    assert_eq!(watcher.status(), Some(130));
}

// @decisions: D-3291
#[test]
fn ctrl_c_ends_the_program_and_the_watcher() {
    let files = Files::app(WAITS);
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("serving one\n");
    #[cfg(unix)]
    watcher.signal_group("INT");
    // The watcher alone hears of it, and tells the program.
    #[cfg(windows)]
    interrupt(&watcher.child, "INT").unwrap();
    assert_eq!(watcher.status(), Some(130));
    watcher.sees("closed\n");
}

// @decisions: D-3291
#[cfg(unix)]
#[test]
fn a_second_ctrl_c_kills_the_program() {
    let files = Files::app(STAYS);
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("serving\n");
    watcher.signal_group("INT");
    watcher.sees("staying\n");
    let start = Instant::now();
    watcher.signal_group("INT");
    assert_eq!(watcher.status(), Some(130));
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "waited for the end"
    );
}

// @decisions: D-3291
#[cfg(unix)]
#[test]
fn sigterm_ends_the_program_and_the_watcher() {
    let files = Files::app(WAITS);
    let mut watcher = files.watch(&["run", "--watch"]);
    watcher.sees("serving one\n");
    interrupt(&watcher.child, "TERM").unwrap();
    assert_eq!(watcher.status(), Some(143));
    watcher.sees("closed\n");
}

// @decisions: D-3293
#[test]
fn json_has_the_notes_as_objects() {
    let files = Files::app(&prints("hello"));
    let mut watcher = files.watch(&["--format", "json", "run", "--watch"]);
    watcher.sees("{\"type\":\"note\",\"message\":\"watching for changes (exit status 0)\"}\n");
    files.write("app/src/main.cheby", &prints("hello"));
    watcher.sees("{\"type\":\"note\",\"message\":\"src/main.cheby changed, running again\"}\n");
}

// @decisions: D-3289
#[test]
fn what_cannot_be_watched_is_refused() {
    let files = Files::app(&prints("hello"));
    let (status, said) = files.fails(&["run", "--watch", "-"]);
    assert_eq!(status, Some(1));
    assert_eq!(
        said,
        "error: `--watch` has no file to watch when the source is on standard input\n"
    );
    let (status, said) = files.fails(&["check", "--watch", "--fix"]);
    assert_eq!(status, Some(2), "{said}");
    let (status, said) = files.fails(&["check", "--watch", "absent.cheby"]);
    assert_eq!(status, Some(1));
    assert_eq!(said, "error: there is no file `absent.cheby`\n");
    std::fs::remove_file(Path::new(files.dir.path()).join("app/cheby.toml")).unwrap();
    let (status, said) = files.fails(&["test", "--watch"]);
    assert_eq!(status, Some(1));
    assert!(said.contains("could not find `cheby.toml`"), "{said}");
}
