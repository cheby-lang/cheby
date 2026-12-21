//! D-1321's first reproduction, end to end through `cheby run` (D-2618,
//! D-2653): a fiber parks inside the closure of `map::upsert`, `main` wakes
//! it with a send and then blocks its worker in a write of 4 MiB to a
//! standard error that nobody reads yet. The send puts the woken fiber in
//! the runnext slot of `main`'s worker, which no thief takes, and a write
//! to a standard stream hands nothing off, so before the monitor's move the
//! fiber waited until the write returned, with another worker idle, and
//! nothing reported it. With the move it finishes on another worker and
//! prints its line while the write still waits.
//!
//! `main` sleeps 50 ms between the updater's word that it waits and the
//! send, so that the updater has finished parking: a send that finds it
//! still parking leaves it to its own worker, which runs it. And `main`
//! builds the 4 MiB before the send, so that it runs no Cheby code between
//! the send and the write: an entry check there could take the monitor's
//! request to yield, which would free the worker without the move. Either
//! would let the test pass without the move. The sleep is no bound on
//! time, and a send that comes early only makes the test weaker for that
//! run.
//!
//! The test reads standard output and leaves standard error unread until
//! the updater's line has arrived, then reads it to its end, which lets the
//! write and the program finish. `map::upsert` is called directly, which
//! calls the closure from generated code (D-1785), and as a value, which
//! calls it from the kernel (D-2652). The programs run at
//! `CHEBY_THREADS` 2 and 4: at 1, a blocked worker holds every worker, so
//! no fiber runs until the call returns (D-042, D-684, D-2653).
//!
//! `BLOCKED_WORKER_CHEBY`, when set, names the `cheby` the tests run
//! instead of the one cargo built.
//!
//! Unix only: the tests hold the child's standard error as a pipe
//! (programs do not run on Windows until M6, D-545).

#![cfg(unix)]

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use cheby_test_support::cache::{CACHE_ENV, HarnessCache};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// How long a test waits for output it expects, or for the child to
/// exit, before it kills the child and fails: a guard against a hang,
/// never a measure of speed.
const PATIENCE: Duration = Duration::from_secs(60);

/// The thread counts every test runs its program at.
const THREADS: [&str; 2] = ["2", "4"];

/// The bytes `main` writes to standard error.
const STDERR_BYTES: usize = 4_194_304;

/// The `cheby` the tests run: `BLOCKED_WORKER_CHEBY`, or the one cargo
/// built.
fn cheby() -> PathBuf {
    std::env::var_os("BLOCKED_WORKER_CHEBY")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_cheby")), PathBuf::from)
}

/// The program, with `update`'s call of `map::upsert` given as `call`:
/// a statement that binds `counts` from `map::new()`, `"key"` and
/// `wait`.
fn program(call: &str) -> String {
    format!(
        r#"//! D-1321's first reproduction (D-2618, D-2653): a fiber parks inside the
//! closure of `map::upsert`, and `main` wakes it and then blocks its worker
//! in a write of 4 MiB to a standard error that nobody reads yet.

import std::channel
import std::duration
import std::fiber
import std::io
import std::map
import std::string
import std::time

/// Stores the number that arrives on `values` under `"key"`, from inside the
/// closure of `map::upsert`, once it has told `started` that it waits.
fn update(started: channel::Sender<Nil>, values: channel::Receiver<Int>) -> Int {{
  let wait = fn(_) {{
    let assert Ok(Nil) = channel::send(started, Nil)
    let assert Ok(n) = channel::receive(values)
    n
  }}
{call}
  case map::get(counts, "key") {{
    Some(n) => n
    None => -1
  }}
}}

fn main() {{
  // Built first: between the send and the write `main` runs no code whose
  // entry check could take the monitor's request to yield.
  let text = string::repeat("x", 4_194_304)
  let (started_tx, started_rx) = channel::new::<Nil>(1)
  let (values_tx, values_rx) = channel::new::<Int>(0)
  let outcome = {{
    use owner <- fiber::scope()
    let updater = fiber::spawn(owner, fn() {{
      let n = update(started_tx, values_rx)
      io::println("updated: {{n}}")
    }})
    let assert Ok(Nil) = channel::receive(started_rx)
    // The updater finishes parking meanwhile, so that the send wakes it
    // into the runnext slot of the worker that runs `main`.
    time::sleep(duration::milliseconds(50))
    let assert Ok(Nil) = channel::send(values_tx, 7)
    io::eprint(text)
    fiber::join(updater)
  }}
  case outcome {{
    Ok(Nil) => io::println("main: done")
    Err(_) => io::println("main: failed")
  }}
}}
"#
    )
}

/// The direct call, whose closure generated code calls (D-1785).
const DIRECT: &str = "  let counts = map::upsert(map::new(), \"key\", wait)";

/// The call through a value, whose closure the kernel calls (D-2652).
const AS_A_VALUE: &str = "  let up = map::upsert\n  let counts = up(map::new(), \"key\", wait)";

/// A package `name` in this test binary's scratch directory, with
/// `main` as its root module. The process id keeps two runs of the binary
/// at once apart.
#[expect(
    clippy::unwrap_used,
    reason = "a test helper: failing to write the package fails the test"
)]
fn package(name: &str, main: &str) -> PathBuf {
    let dir = Path::new(TMP)
        .join("blocked_worker")
        .join(format!("{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("cheby.toml"),
        "name = \"app\"\nversion = \"0.1.0\"\ncapabilities = []\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.cheby"), main).unwrap();
    dir
}

/// A `cheby run` whose standard output a thread reads line by line, and
/// whose standard error stays unread until [`Running::drain_stderr`].
/// Dropping it kills the child, so a failed assertion leaves no process
/// behind.
struct Running {
    child: Child,
    lines: mpsc::Receiver<String>,
    threads: &'static str,
    /// The child's build cache, deleted with this value.
    _cache: HarnessCache,
}

impl Running {
    /// Starts `cheby run` in `dir` at `CHEBY_THREADS=threads`, with
    /// standard input null.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: failing to spawn `cheby` fails the test"
    )]
    fn start(dir: &Path, threads: &'static str) -> Self {
        let cache = HarnessCache::create("cli-blocked-worker").unwrap();
        let mut child = Command::new(cheby())
            .args(["--color=never", "run"])
            .current_dir(dir)
            .env("NO_COLOR", "1")
            .env(CACHE_ENV, cache.path())
            .env("CHEBY_THREADS", threads)
            .env_remove("CHEBY_RT_STRESS_MIGRATE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            threads,
            _cache: cache,
        }
    }

    /// The next line of standard output; fails if none comes within
    /// [`PATIENCE`] or the output ends first.
    #[expect(clippy::panic, reason = "a test helper: a missing line fails the test")]
    fn next_line(&mut self, what: &str) -> String {
        match self.lines.recv_timeout(PATIENCE) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                self.kill();
                panic!(
                    "CHEBY_THREADS={}: no {what} within {PATIENCE:?} while standard error \
                     was not read",
                    self.threads
                );
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.kill();
                let stderr = self.drain_stderr();
                let shown = stderr.get(..stderr.len().min(2_000)).unwrap_or_default();
                panic!(
                    "CHEBY_THREADS={}: the output ended before the {what}: {shown}",
                    self.threads
                );
            }
        }
    }

    /// Reads standard error to its end, which lets a write that waits for
    /// a reader go on.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: an unreadable pipe fails the test"
    )]
    fn drain_stderr(&mut self) -> String {
        let mut text = String::new();
        if let Some(mut stderr) = self.child.stderr.take() {
            stderr.read_to_string(&mut text).unwrap();
        }
        text
    }

    /// Waits for the child to exit within [`PATIENCE`] and returns its
    /// status and the lines of standard output not read yet.
    #[expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "a test helper: a child that cannot be waited for fails the test"
    )]
    fn finish(mut self) -> (Option<i32>, Vec<String>) {
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status.code();
            }
            if start.elapsed() > PATIENCE {
                self.kill();
                panic!(
                    "CHEBY_THREADS={}: the child did not exit within {PATIENCE:?}",
                    self.threads
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut rest = Vec::new();
        while let Ok(line) = self.lines.recv_timeout(PATIENCE) {
            rest.push(line);
        }
        (status, rest)
    }

    /// Kills the child, if it still runs.
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            self.kill();
        }
    }
}

/// Runs the program with `call` at each thread count: the updater's line
/// arrives while standard error is unread, then standard error holds the
/// 4 MiB, and the program ends with `main: done` and status 0.
fn finishes_while_main_blocks(name: &str, call: &str) {
    let dir = package(name, &program(call));
    for threads in THREADS {
        let mut child = Running::start(&dir, threads);
        assert_eq!(
            child.next_line("updater's line"),
            "updated: 7",
            "CHEBY_THREADS={threads}"
        );
        let stderr = child.drain_stderr();
        assert_eq!(stderr.len(), STDERR_BYTES, "CHEBY_THREADS={threads}");
        assert!(
            stderr.bytes().all(|byte| byte == b'x'),
            "CHEBY_THREADS={threads}: standard error held more than the write"
        );
        let (status, rest) = child.finish();
        assert_eq!(rest, ["main: done"], "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// D-1321, D-2618, D-2653, H3.2's done-when: `map::upsert` called
/// directly.
#[test]
fn blocked_worker_a_fiber_in_a_direct_upsert_closure_finishes_elsewhere() {
    finishes_while_main_blocks("direct", DIRECT);
}

/// D-1321, D-2618, D-2652, D-2653, H3.2's done-when: `map::upsert` called
/// as a value, through its kernel.
#[test]
fn blocked_worker_a_fiber_in_an_upsert_closure_called_as_a_value_finishes_elsewhere() {
    finishes_while_main_blocks("as_a_value", AS_A_VALUE);
}
