//! Standard input, standard output and file IO under fibers, end to end
//! through `cheby run` (D-683, D-684, D-692, D-670, D-1065): a fiber
//! blocked in `io::read_line` or in a file call waits on the blocking
//! pool, so the other fibers keep running, also at `CHEBY_THREADS=1`; a
//! timeout around a read abandons the read's refill, whose line stays in
//! standard input's reader for the next read, and does not hold the exit
//! (D-1065); a timeout around a file write waits for the write (D-670); one
//! `println` is one write. The `stdin_mix_*` tests read standard input
//! through `file::stdin()` handles and `io::read_line` together (D-1071,
//! D-823), and check that reads under timeouts lose no line (D-1065).
//!
//! Each test runs its program as a child at `CHEBY_THREADS` 1, 2 and 4. A
//! test that waits ends through the child's output or through closing its
//! standard input, never through a timeout: [`PATIENCE`] only stops a hung
//! child. Time is asserted only as a lower bound, and a wait is measured by
//! the program, not by when its lines reach the test.
//!
//! `BLOCKING_IO_CHEBY`, when set, names the `cheby` the tests run instead
//! of the one cargo built, so that a loop runs a copy that no build
//! replaces meanwhile.
//!
//! The tests of a FIFO wait for a file that Windows does not have.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cheby_test_support::cache::{CACHE_ENV, HarnessCache};
use cheby_test_support::process;

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// How long a test waits for output it expects, or for the child to
/// exit, before it kills the child and fails: a guard against a hang,
/// never a measure of speed.
const PATIENCE: Duration = Duration::from_secs(60);

/// The thread counts every test runs its program at.
const THREADS: [&str; 3] = ["1", "2", "4"];

/// The `cheby` the tests run: `BLOCKING_IO_CHEBY`, or the one cargo built.
fn cheby() -> PathBuf {
    std::env::var_os("BLOCKING_IO_CHEBY")
        .map_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_cheby")), PathBuf::from)
}

/// The manifest of a package named `app` whose code needs
/// `capabilities` (D-2637).
fn manifest(capabilities: &[&str]) -> String {
    let names: Vec<String> = capabilities.iter().map(|c| format!("\"{c}\"")).collect();
    format!(
        "name = \"app\"\nversion = \"0.1.0\"\ncapabilities = [{}]\n",
        names.join(", ")
    )
}

/// A package `name` in this test binary's scratch directory, with `main`
/// as its root module and the `capabilities` it needs. The process id
/// keeps two runs of the binary at once apart.
#[expect(
    clippy::unwrap_used,
    reason = "a test helper: failing to write the package fails the test"
)]
fn package(name: &str, capabilities: &[&str], main: &str) -> PathBuf {
    let dir = Path::new(TMP)
        .join("blocking_io")
        .join(format!("{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("cheby.toml"), manifest(capabilities)).unwrap();
    std::fs::write(dir.join("src/main.cheby"), main).unwrap();
    dir
}

/// `cheby run` in `dir` at `CHEBY_THREADS=threads`, with standard input
/// null, killed after [`PATIENCE`].
fn run(dir: &Path, threads: &str) -> process::RunOutput {
    run_with_input(dir, threads, None)
}

/// `cheby run` in `dir` at `CHEBY_THREADS=threads`, with `input` piped to
/// standard input (null for `None`), killed after [`PATIENCE`].
#[expect(
    clippy::unwrap_used,
    reason = "a test helper: failing to spawn `cheby` fails the test"
)]
fn run_with_input(dir: &Path, threads: &str, input: Option<&[u8]>) -> process::RunOutput {
    // A fresh build cache of this command (D-1128).
    let cache = HarnessCache::create("cli-blocking-io").unwrap();
    let mut cmd = Command::new(cheby());
    cmd.args(["--color=never", "run"])
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("CHEBY_THREADS", threads);
    cache.apply(&mut cmd);
    process::run(cmd, input, PATIENCE).unwrap()
}

/// A running `cheby run` whose standard input the test holds open, and
/// whose standard output it reads line by line. Dropping it kills the
/// child, so a failed assertion leaves no process behind.
struct Running {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Each line of standard output, as the reader thread took it from the
    /// pipe.
    lines: Receiver<String>,
    stderr: Option<JoinHandle<String>>,
    threads: &'static str,
    /// The child's build cache, deleted with this value.
    _cache: HarnessCache,
}

impl Running {
    /// Starts `cheby run` in `dir` at `CHEBY_THREADS=threads`.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: failing to spawn `cheby` fails the test"
    )]
    fn start(dir: &Path, threads: &'static str) -> Self {
        let cache = HarnessCache::create("cli-blocking-io").unwrap();
        let mut child = Command::new(cheby())
            .args(["--color=never", "run"])
            .current_dir(dir)
            .env("NO_COLOR", "1")
            .env(CACHE_ENV, cache.path())
            .env("CHEBY_THREADS", threads)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut stderr = child.stderr.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        Self {
            child,
            stdin,
            lines,
            stderr: Some(stderr),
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
                    "CHEBY_THREADS={}: no {what} within {PATIENCE:?}",
                    self.threads
                );
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.kill();
                let stderr = self.stderr();
                panic!(
                    "CHEBY_THREADS={}: the output ended before the {what}: {stderr}",
                    self.threads
                );
            }
        }
    }

    /// A line of standard output that has already arrived, if any.
    fn arrived(&self) -> Option<String> {
        self.lines.try_recv().ok()
    }

    /// Writes `text` to the child's standard input and flushes it.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper: a pipe that cannot be written fails the test"
    )]
    fn write(&mut self, text: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(text.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// Closes the child's standard input: its next read sees the end of
    /// input.
    fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Closes the child's standard input, waits for it to exit within
    /// [`PATIENCE`], checks that it wrote nothing to standard error, and
    /// returns its status and the lines of standard output not read yet.
    #[expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "a test helper: a child that cannot be waited for fails the test"
    )]
    fn finish(mut self) -> (Option<i32>, Vec<String>) {
        self.close_stdin();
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
        let stderr = self.stderr();
        assert_eq!(stderr, "", "CHEBY_THREADS={}: standard error", self.threads);
        (status, rest)
    }

    /// Waits for the child to exit while its standard input stays open,
    /// and returns its status; fails if it has not exited within `limit`.
    #[expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "a test helper: a child that cannot be waited for fails the test"
    )]
    fn wait_with_open_stdin(&mut self, limit: Duration) -> Option<i32> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            if start.elapsed() > limit {
                self.kill();
                panic!(
                    "CHEBY_THREADS={}: the child did not exit within {limit:?} with standard input open",
                    self.threads
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The child's standard error, once it has ended.
    fn stderr(&mut self) -> String {
        self.stderr
            .take()
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default()
    }

    /// Kills the child, if it still runs.
    fn kill(&mut self) {
        self.stdin = None;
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

/// A scoped reader that blocks in `io::read_line`, and a channel
/// ping-pong of 1000 rounds between two other fibers of the scope, whose
/// result `main` prints before it joins the reader.
const READER_AND_PING_PONG: &str = r#"//! A scoped reader blocks in `io::read_line` while two other fibers play a
//! channel ping-pong, whose result `main` prints before it joins the reader.

import std::channel
import std::fiber
import std::io

fn pong(requests: channel::Receiver<Int>, replies: channel::Sender<Int>) -> Nil {
  case channel::receive(requests) {
    Ok(-1) => Nil
    Ok(n) => {
      let assert Ok(Nil) = channel::send(replies, n + 1)
      pong(requests, replies)
    }
    Err(_) => Nil
  }
}

fn ping(n: Int, out: channel::Sender<Int>, back: channel::Receiver<Int>) -> Int {
  case n >= 1000 {
    True => {
      let assert Ok(Nil) = channel::send(out, -1)
      n
    }
    False => {
      let assert Ok(Nil) = channel::send(out, n)
      let assert Ok(m) = channel::receive(back)
      ping(m, out, back)
    }
  }
}

fn main() {
  let (started_tx, started_rx) = channel::new::<Nil>(1)
  let (requests_tx, requests_rx) = channel::new::<Int>(0)
  let (replies_tx, replies_rx) = channel::new::<Int>(0)
  let outcome = {
    use owner <- fiber::scope()
    let reader = fiber::spawn(owner, fn() {
      let assert Ok(Nil) = channel::send(started_tx, Nil)
      io::read_line()
    })
    let assert Ok(Nil) = channel::receive(started_rx)
    let _ = fiber::spawn(owner, fn() { pong(requests_rx, replies_tx) })
    let pinger = fiber::spawn(owner, fn() { ping(0, requests_tx, replies_rx) })
    let rounds = fiber::join(pinger)
    io::println("ping-pong: {rounds} rounds")
    case fiber::join(reader) {
      Ok(Some(line)) => io::println("read: {line}")
      Ok(None) => io::println("read: end of input")
      Err(_) => io::println("read: failed")
    }
  }
  case outcome {
    Ok(_) => Nil
    Err(_) => io::println("panicked")
  }
}
"#;

/// I1's done-when (D-683, D-692): a fiber blocked in `io::read_line` on a
/// standard input that stays open leaves the other fibers running, also
/// at one thread, where before the pool the read held the only worker. The
/// ping-pong's line arrives while standard input is still open (the test
/// reads it before it closes the pipe); then the end of input ends the
/// read, and the program exits with 0.
#[test]
fn blocking_io_a_reader_on_open_stdin_leaves_the_other_fibers_running() {
    let dir = package("reader_and_ping_pong", &[], READER_AND_PING_PONG);
    for threads in THREADS {
        let mut child = Running::start(&dir, threads);
        assert_eq!(
            child.next_line("ping-pong line"),
            "ping-pong: 1000 rounds",
            "CHEBY_THREADS={threads}"
        );
        child.close_stdin();
        let (status, rest) = child.finish();
        assert_eq!(rest, ["read: end of input"], "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// A scoped fiber reads standard input to its end and checks every line.
const READ_IN_ORDER: &str = r#"//! A scoped fiber reads standard input to its end and checks that line n
//! is `line n`.

import std::fiber
import std::io

fn read_all(n: Int) -> String {
  case io::read_line() {
    Ok(Some(line)) => case line == "line {n}" {
      True => read_all(n + 1)
      False => "line {n} is {line}"
    }
    Ok(None) => {
      let count = n - 1
      "{count} lines in order"
    }
    Err(_) => "the read failed"
  }
}

fn main() {
  let outcome = {
    use owner <- fiber::scope()
    let reader = fiber::spawn(owner, fn() { read_all(1) })
    io::println(fiber::join(reader))
  }
  case outcome {
    Ok(_) => Nil
    Err(_) => io::println("panicked")
  }
}
"#;

/// D-823, D-474, D-305: 20001 piped lines, more than one
/// read of the reader's buffer, the last one with no ending, reach the
/// program whole and in order, whether a line was already buffered (taken
/// on the fiber) or had to be waited for (on the blocking pool).
#[test]
fn blocking_io_a_reader_gets_every_piped_line_in_order() {
    let dir = package("read_in_order", &[], READ_IN_ORDER);
    let mut input = (1..=20000).fold(String::new(), |mut text, n| {
        let _ = writeln!(text, "line {n}");
        text
    });
    input.push_str("line 20001");
    for threads in THREADS {
        let out = run_with_input(&dir, threads, Some(input.as_bytes()));
        assert_eq!(out.stderr, "", "CHEBY_THREADS={threads}");
        assert_eq!(
            out.stdout, "20001 lines in order\n",
            "CHEBY_THREADS={threads}"
        );
        assert_eq!(
            out.status,
            Some(0),
            "CHEBY_THREADS={threads}: {}",
            out.describe_status()
        );
    }
}

/// A 100 ms timeout around `io::read_line`, then a second read.
const TIMED_READ: &str = r#"//! A 100 ms timeout around `io::read_line`, then a second read. The
//! timeout's result line says how long the program waited for it.

import std::duration
import std::fiber
import std::io
import std::time

fn main() {
  io::println("waiting")
  let start = time::monotonic()
  case fiber::timeout(duration::milliseconds(100), fn() { io::read_line() }) {
    Err(fiber::TimedOut) => {
      let waited = duration::to_milliseconds(time::elapsed(start))
      io::println("TimedOut after {waited} ms")
    }
    Err(fiber::Panicked(_)) => io::println("panicked")
    Ok(_) => io::println("returned in time")
  }
  case io::read_line() {
    Ok(Some(line)) => io::println("next: {line}")
    Ok(None) => io::println("next: end of input")
    Err(_) => io::println("next: failed")
  }
}
"#;

/// The lower bound on the wait for `TimedOut` that the tests assert: the
/// timeout's 100 ms. The program measures the wait itself, from before the
/// timeout to its result, with `time::monotonic`, which reads the clock the
/// timers use (D-1021), and a timer never fires before its deadline. The
/// test never times the lines as they reach it: a test process that is not
/// scheduled for longer than the timeout reads `waiting` and `TimedOut`
/// together, microseconds apart, though the program waited its 100 ms.
const TIMED_OUT_AFTER: Duration = Duration::from_millis(100);

/// Checks that `line` is a timeout's result line, `TimedOut after <n> ms`,
/// with a wait of at least [`TIMED_OUT_AFTER`].
fn assert_timed_out(line: &str, threads: &str) {
    let waited = line
        .strip_prefix("TimedOut after ")
        .and_then(|rest| rest.strip_suffix(" ms"))
        .and_then(|ms| ms.parse::<u64>().ok())
        .map(Duration::from_millis);
    assert!(
        waited.is_some_and(|waited| waited >= TIMED_OUT_AFTER),
        "CHEBY_THREADS={threads}: expected `TimedOut after <n> ms` with at least \
         {TIMED_OUT_AFTER:?}, got {line:?}"
    );
}

/// D-1065, which refines D-670 (M2's `blocking_io_a_timeout_around_read_line_waits_for_the_line`,
/// rewritten to the new rule): a cancellation abandons a refill of
/// standard input's reader. The timeout's limit passes 100 ms into the
/// read, and `TimedOut` comes then, before the test writes anything; the
/// line the test writes afterwards lands in the reader, and the next
/// `io::read_line` returns it: no line is lost.
#[test]
fn blocking_io_a_timeout_around_read_line_abandons_the_refill() {
    let dir = package("timed_read", &[], TIMED_READ);
    for threads in THREADS {
        let mut child = Running::start(&dir, threads);
        assert_eq!(child.next_line("first line"), "waiting");
        assert_timed_out(&child.next_line("timeout's result"), threads);
        child.write("first\n");
        assert_eq!(
            child.next_line("next read's line"),
            "next: first",
            "CHEBY_THREADS={threads}"
        );
        let (status, rest) = child.finish();
        assert_eq!(rest, Vec::<String>::new(), "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// A 100 ms timeout around `io::read_line`, then a read on another fiber.
const TIMED_READ_THEN_OTHER_FIBER: &str = r#"//! A 100 ms timeout around `io::read_line`, then a read on another fiber.

import std::duration
import std::fiber
import std::io

fn main() {
  io::println("waiting")
  case fiber::timeout(duration::milliseconds(100), fn() { io::read_line() }) {
    Err(fiber::TimedOut) => io::println("TimedOut")
    Err(fiber::Panicked(_)) => io::println("panicked")
    Ok(_) => io::println("returned in time")
  }
  let outcome = {
    use owner <- fiber::scope()
    let reader = fiber::spawn(owner, fn() { io::read_line() })
    case fiber::join(reader) {
      Ok(Some(line)) => io::println("other fiber: {line}")
      Ok(None) => io::println("other fiber: end of input")
      Err(_) => io::println("other fiber: failed")
    }
  }
  case outcome {
    Ok(_) => Nil
    Err(_) => io::println("panicked")
  }
}
"#;

/// D-1065, D-548: a fiber's read is cancelled on a pipe nobody writes;
/// another fiber's read then waits behind the abandoned refill, which
/// still holds the reader; the line the test writes afterwards reaches
/// that other fiber.
#[test]
fn blocking_io_another_fiber_reads_an_abandoned_line() {
    let dir = package(
        "timed_read_then_other_fiber",
        &[],
        TIMED_READ_THEN_OTHER_FIBER,
    );
    for threads in THREADS {
        let mut child = Running::start(&dir, threads);
        assert_eq!(child.next_line("first line"), "waiting");
        assert_eq!(
            child.next_line("timeout's result"),
            "TimedOut",
            "CHEBY_THREADS={threads}"
        );
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            child.arrived(),
            None,
            "CHEBY_THREADS={threads}: the other fiber read before the line was written"
        );
        child.write("line one\n");
        assert_eq!(
            child.next_line("other fiber's line"),
            "other fiber: line one",
            "CHEBY_THREADS={threads}"
        );
        let (status, rest) = child.finish();
        assert_eq!(rest, Vec::<String>::new(), "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// A 100 ms timeout around `io::read_line`, after which `main` returns.
const TIMED_READ_THEN_EXIT: &str = r#"//! A 100 ms timeout around `io::read_line`, after which `main` returns.

import std::duration
import std::fiber
import std::io

fn main() {
  io::println("waiting")
  case fiber::timeout(duration::milliseconds(100), fn() { io::read_line() }) {
    Err(fiber::TimedOut) => io::println("TimedOut")
    Err(fiber::Panicked(_)) => io::println("panicked")
    Ok(_) => io::println("returned in time")
  }
}
"#;

/// How long a child whose `main` has returned may take to exit while its
/// standard input stays open: well within [`PATIENCE`].
const EXIT_LIMIT: Duration = Duration::from_secs(10);

/// D-1065, D-1165: `main` returns after the timeout
/// abandoned its read, while standard input stays open and unwritten and
/// the abandoned refill still waits for it; the process exits with 0
/// without waiting for the refill.
// @decisions: D-1165
#[test]
fn blocking_io_an_abandoned_refill_does_not_hold_the_exit() {
    let dir = package("timed_read_then_exit", &[], TIMED_READ_THEN_EXIT);
    for threads in THREADS {
        let mut child = Running::start(&dir, threads);
        assert_eq!(child.next_line("first line"), "waiting");
        assert_eq!(
            child.next_line("timeout's result"),
            "TimedOut",
            "CHEBY_THREADS={threads}"
        );
        let status = child.wait_with_open_stdin(EXIT_LIMIT);
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
        let (status, rest) = child.finish();
        assert_eq!(rest, Vec::<String>::new(), "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// A 100 ms timeout around `io::write_file` to the FIFO `fifo`.
const TIMED_WRITE: &str = r#"//! A 100 ms timeout around `io::write_file` to the FIFO `fifo`.

import std::duration
import std::fiber
import std::io

fn main() {
  io::println("waiting")
  let write = fn() { io::write_file("fifo", "the whole text\n") }
  case fiber::timeout(duration::milliseconds(100), write) {
    Err(fiber::TimedOut) => io::println("TimedOut")
    Err(fiber::Panicked(_)) => io::println("panicked")
    Ok(_) => io::println("returned in time")
  }
}
"#;

/// D-670 as D-1065 keeps it: a write on the blocking pool cannot be
/// abandoned, since the caller must know whether it happened. The write's
/// open of a FIFO blocks until the test opens it for reading, about 500 ms
/// after `waiting`, long past the timeout's 100 ms; `TimedOut` comes only
/// once the test has opened the FIFO and read the whole text.
#[test]
#[cfg_attr(
    windows,
    ignore = "Windows has no FIFO among its files, whose open would wait"
)]
fn blocking_io_a_timeout_around_a_file_write_waits() {
    let dir = package("timed_write", &["file-write"], TIMED_WRITE);
    let fifo = dir.join("fifo");
    for threads in THREADS {
        if fifo.exists() {
            std::fs::remove_file(&fifo).expect("the old FIFO cannot be removed");
        }
        let made = Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo cannot be run");
        assert!(made.success(), "mkfifo failed: {made}");
        let mut child = Running::start(&dir, threads);
        assert_eq!(child.next_line("first line"), "waiting");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            child.arrived(),
            None,
            "CHEBY_THREADS={threads}: printed before the FIFO was opened"
        );
        let text = std::fs::read_to_string(&fifo).expect("the FIFO cannot be read");
        assert_eq!(text, "the whole text\n", "CHEBY_THREADS={threads}");
        assert_eq!(
            child.next_line("timeout's result"),
            "TimedOut",
            "CHEBY_THREADS={threads}"
        );
        let (status, rest) = child.finish();
        assert_eq!(rest, Vec::<String>::new(), "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// 512 fibers that each open the FIFO `fifo` for reading, and later one that
/// opens it for writing. The writer keeps it open until every reader has it
/// open, so that a reader that comes late finds a writer too. Nobody reads:
/// when the last writer of a FIFO closes it, macOS wakes only one or two of
/// the readers that wait for its end, also those of a C program.
const READERS_AND_WRITER: &str = r#"//! 512 fibers open one FIFO to read it, and a later one opens it to write.

import std::channel
import std::duration
import std::fiber
import std::file
import std::io
import std::list
import std::time

fn read(opened: channel::Sender<Nil>) -> Result<Nil, io::Error> {
  use _ <- file::with_open("fifo")
  let assert Ok(Nil) = channel::send(opened, Nil)
  Ok(Nil)
}

fn write(opened: channel::Receiver<Nil>, readers: Int) -> Result<Nil, io::Error> {
  use _ <- file::with_create("fifo")
  list::each(list::range(0, readers), fn(_) { let assert Ok(Nil) = channel::receive(opened) })
  Ok(Nil)
}

fn main() {
  let readers = 512
  let (opened_tx, opened_rx) = channel::new::<Nil>(readers)
  let outcome = {
    use owner <- fiber::scope()
    let reads = list::map(list::range(0, readers), fn(_) {
      fiber::spawn(owner, fn() { read(opened_tx) })
    })
    // Every reader's open is on the pool and waits for a writer by then. A
    // writer that comes earlier only makes the program weaker as a test.
    time::sleep(duration::milliseconds(200))
    let writer = fiber::spawn(owner, fn() { write(opened_rx, readers) })
    let assert Ok(Nil) = fiber::join(writer)
    list::each(reads, fn(reader) { let assert Ok(_) = fiber::join(reader) })
  }
  case outcome {
    Ok(Nil) => io::println("{readers} readers done")
    Err(_) => io::println("panicked")
  }
}
"#;

/// D-1321's second reproduction (D-2654): 512 fibers that wait in the open
/// of one FIFO leave a pool thread to the fiber that opens it for writing.
/// With the pool's cap of 512 threads the writer's open waited in the queue
/// behind theirs, and nothing ended or reported the program.
/// `pool_512_readers_of_one_pipe_leave_its_writer_a_thread` of
/// `cheby_runtime` runs the same on an anonymous pipe, on Windows too.
// @decisions: D-2654
#[test]
#[cfg_attr(
    windows,
    ignore = "Windows has no FIFO among its files, whose open would wait"
)]
fn blocking_io_512_readers_of_one_fifo_leave_its_writer_a_thread() {
    let dir = package(
        "readers_and_writer",
        &["file-read", "file-write"],
        READERS_AND_WRITER,
    );
    let made = Command::new("mkfifo")
        .arg(dir.join("fifo"))
        .status()
        .expect("mkfifo cannot be run");
    assert!(made.success(), "mkfifo failed: {made}");
    for threads in THREADS {
        let cache = HarnessCache::create("cli-blocking-io").expect("no build cache");
        // Each reader holds a descriptor, and macOS starts a process with
        // room for 256.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "ulimit -n 2048 && exec \"$0\" \"$@\""])
            .arg(cheby())
            .args(["--color=never", "run"])
            .current_dir(&dir)
            .env("NO_COLOR", "1")
            .env("CHEBY_THREADS", threads);
        cache.apply(&mut cmd);
        let output = process::run(cmd, None, PATIENCE).expect("cheby did not run");
        assert_eq!(
            (output.stdout.as_str(), output.stderr.as_str()),
            ("512 readers done\n", ""),
            "CHEBY_THREADS={threads}"
        );
    }
}

/// Eight fibers, each printing 200 lines of 1000 copies of its own
/// letter.
const EIGHT_PRINTERS: &str = r#"//! Eight fibers, each printing 200 lines of 1000 copies of its own letter.

import std::fiber
import std::io
import std::list
import std::string

fn print_lines(line: String, left: Int) -> Nil {
  case left > 0 {
    True => {
      io::println(line)
      print_lines(line, left - 1)
    }
    False => Nil
  }
}

fn main() {
  let outcome = {
    use owner <- fiber::scope()
    list::each(["a", "b", "c", "d", "e", "f", "g", "h"], fn(letter) {
      let line = string::repeat(letter, 1000)
      let _ = fiber::spawn(owner, fn() { print_lines(line, 200) })
      Nil
    })
  }
  case outcome {
    Ok(_) => Nil
    Err(_) => io::println("panicked")
  }
}
"#;

/// D-684: one `println` is one write under standard output's lock, so the
/// lines of fibers that print at once never mix: every line is 1000
/// copies of one letter, and each letter has exactly 200 lines. The order
/// of the lines is not checked.
#[test]
fn blocking_io_printed_lines_stay_whole_under_concurrency() {
    let dir = package("eight_printers", &[], EIGHT_PRINTERS);
    let expected: BTreeMap<char, usize> = ('a'..='h').map(|letter| (letter, 200)).collect();
    for threads in THREADS {
        let out = run(&dir, threads);
        assert_eq!(out.stderr, "", "CHEBY_THREADS={threads}");
        assert_eq!(
            out.status,
            Some(0),
            "CHEBY_THREADS={threads}: {}",
            out.describe_status()
        );
        let mut counts: BTreeMap<char, usize> = BTreeMap::new();
        for (index, line) in out.stdout.lines().enumerate() {
            let mut letters = line.chars();
            let first = letters.next();
            assert!(
                line.len() == 1000 && letters.all(|letter| Some(letter) == first),
                "CHEBY_THREADS={threads}: line {index} is not whole: {line:?}"
            );
            if let Some(letter) = first {
                let count = counts.entry(letter).or_default();
                *count = count.saturating_add(1);
            }
        }
        assert_eq!(counts, expected, "CHEBY_THREADS={threads}");
        assert!(
            out.stdout.ends_with('\n'),
            "CHEBY_THREADS={threads}: the last line has no ending"
        );
    }
}

/// Sixteen fibers, each writing its own file and reading it back.
const SIXTEEN_FILES: &str = r#"//! Sixteen fibers, each writing its own file and reading it back.

import std::fiber
import std::io
import std::list
import std::string

fn round_trip(n: Int) -> String {
  let path = "file_{n}.txt"
  let text = string::repeat("fiber {n}\n", 100)
  case io::write_file(path, text) {
    Ok(_) => case io::read_file(path) {
      Ok(back) => case back == text {
        True => "file {n}: ok"
        False => "file {n}: read back other text"
      }
      Err(_) => "file {n}: the read failed"
    }
    Err(_) => "file {n}: the write failed"
  }
}

fn main() {
  let outcome = {
    use owner <- fiber::scope()
    let fibers = list::map(list::range(1, 17), fn(n) {
      fiber::spawn(owner, fn() { round_trip(n) })
    })
    list::each(fibers, fn(child) { io::println(fiber::join(child)) })
  }
  case outcome {
    Ok(_) => Nil
    Err(_) => io::println("panicked")
  }
}
"#;

/// D-683, D-692: sixteen fibers of one scope write and read back their own
/// files at once, each parked while the blocking pool runs its call, and
/// each gets its own text back. Joined in a fixed order, the output is
/// fixed.
#[test]
fn blocking_io_fibers_write_and_read_back_their_own_files() {
    let dir = package("sixteen_files", &["file-read", "file-write"], SIXTEEN_FILES);
    let expected = (1..=16).fold(String::new(), |mut text, n| {
        let _ = writeln!(text, "file {n}: ok");
        text
    });
    for threads in THREADS {
        let out = run(&dir, threads);
        assert_eq!(out.stderr, "", "CHEBY_THREADS={threads}");
        assert_eq!(out.stdout, expected, "CHEBY_THREADS={threads}");
        assert_eq!(
            out.status,
            Some(0),
            "CHEBY_THREADS={threads}: {}",
            out.describe_status()
        );
    }
}

/// Standard input through a `stdin()` handle and `io::read_line` in turn,
/// then the rest as bytes; output through a `stdout()` handle and
/// `io::print` in turn.
const STDIN_MIX: &str = r#"//! Reads standard input through a `stdin()` handle and `io::read_line` in
//! turn, then the rest as bytes, and writes what it read through a
//! `stdout()` handle and `io::print` in turn.

import std::bytes
import std::file
import std::io

fn line_or(read: Result<Option<String>, io::Error>) -> String {
  case read {
    Ok(Some(line)) => line
    Ok(None) => "end"
    Err(_) => "failed"
  }
}

fn count_rest(input: file::File, total: Int) -> Int {
  case file::read_bytes(input, 65_536) {
    Ok(Some(data)) => count_rest(input, total + bytes::length(data))
    Ok(None) => total
    Err(_) => -1
  }
}

fn main() {
  let input = file::stdin()
  let output = file::stdout()
  let first = line_or(file::read_line(input))
  let second = line_or(io::read_line())
  let third = line_or(file::read_line(input))
  let fourth = line_or(io::read_line())
  let rest = count_rest(input, 0)
  let _ = file::write(output, "<{first}>")
  io::print("<{second}>")
  let _ = file::write(output, "<{third}>")
  io::print("<{fourth}>")
  let _ = file::write_line(output, "<{rest}>")
  io::println("done")
}
"#;

/// D-1071, D-823, D-365, D-574: `file::read_line(file::stdin())` and
/// `io::read_line()` take lines from standard input's one reader in input
/// order, a `stdin()` handle reads the rest as bytes, and text written
/// through a `stdout()` handle and through `io::print` comes out in the
/// order it was written.
#[test]
fn stdin_mix_handle_and_io_reads_keep_the_input_order() {
    let dir = package("stdin_mix", &[], STDIN_MIX);
    for threads in THREADS {
        let out = run_with_input(&dir, threads, Some(b"one\ntwo\r\nthree\nfour\nfive\nsix"));
        assert_eq!(out.stderr, "", "CHEBY_THREADS={threads}");
        assert_eq!(
            out.stdout, "<one><two><three><four><8>\ndone\n",
            "CHEBY_THREADS={threads}"
        );
        assert_eq!(
            out.status,
            Some(0),
            "CHEBY_THREADS={threads}: {}",
            out.describe_status()
        );
    }
}

/// A 100 ms timeout around `file::read_line(file::stdin())`, then a second
/// read through `io::read_line`.
const TIMED_HANDLE_READ: &str = r#"//! A 100 ms timeout around `file::read_line(file::stdin())`, then a
//! second read through `io::read_line`. The timeout's result line says how
//! long the program waited for it.

import std::duration
import std::fiber
import std::file
import std::io
import std::time

fn main() {
  io::println("waiting")
  let input = file::stdin()
  let start = time::monotonic()
  case fiber::timeout(duration::milliseconds(100), fn() { file::read_line(input) }) {
    Err(fiber::TimedOut) => {
      let waited = duration::to_milliseconds(time::elapsed(start))
      io::println("TimedOut after {waited} ms")
    }
    Err(fiber::Panicked(_)) => io::println("panicked")
    Ok(_) => io::println("returned in time")
  }
  case io::read_line() {
    Ok(Some(line)) => io::println("next: {line}")
    Ok(None) => io::println("next: end of input")
    Err(_) => io::println("next: failed")
  }
}
"#;

/// D-1065, D-1071: a cancellation abandons the refill of a `stdin()`
/// handle's read, which is standard input's one reader: `TimedOut` comes
/// before the test writes anything, and the line written afterwards
/// reaches the next read, made through `io::read_line`.
#[test]
fn stdin_mix_a_cancelled_handle_refill_loses_no_line() {
    let dir = package("timed_handle_read", &[], TIMED_HANDLE_READ);
    for threads in THREADS {
        let mut child = Running::start(&dir, threads);
        assert_eq!(child.next_line("first line"), "waiting");
        assert_timed_out(&child.next_line("timeout's result"), threads);
        child.write("first\n");
        assert_eq!(
            child.next_line("next read's line"),
            "next: first",
            "CHEBY_THREADS={threads}"
        );
        let (status, rest) = child.finish();
        assert_eq!(rest, Vec::<String>::new(), "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// Reads standard input with `io::read_line` in a loop under
/// `fiber::timeout`, and prints every line it gets.
const TIMED_READ_LOOP: &str = r#"//! Reads standard input with `io::read_line` in a loop under
//! `fiber::timeout`, waiting 25 us after a line and a quarter longer after
//! each timeout, and prints every line it gets. A wait past a second ends
//! the loop, so a lost line costs seconds, never a hang.

import std::duration
import std::fiber
import std::io

fn collect(count: Int, wait: Int) -> Int {
  case wait > 1_000_000 {
    True => count
    False => {
      let attempt = fiber::timeout(duration::microseconds(wait), fn() { io::read_line() })
      case attempt {
        Ok(Ok(Some(line))) => {
          io::println("got {line}")
          collect(count + 1, 25)
        }
        Ok(Ok(None)) => count
        Ok(Err(_)) => count
        Err(_) => collect(count, wait + wait / 4 + 1)
      }
    }
  }
}

fn main() {
  let total = collect(0, 25)
  io::println("total {total}")
}
"#;

/// [`TIMED_READ_LOOP`] through a `stdin()` handle.
const TIMED_HANDLE_READ_LOOP: &str = r#"//! Reads standard input through a `stdin()` handle in a loop under
//! `fiber::timeout`, waiting 25 us after a line and a quarter longer after
//! each timeout, and prints every line it gets. A wait past a second ends
//! the loop, so a lost line costs seconds, never a hang.

import std::duration
import std::fiber
import std::file
import std::io

fn collect(input: file::File, count: Int, wait: Int) -> Int {
  case wait > 1_000_000 {
    True => count
    False => {
      let attempt = fiber::timeout(duration::microseconds(wait), fn() { file::read_line(input) })
      case attempt {
        Ok(Ok(Some(line))) => {
          io::println("got {line}")
          collect(input, count + 1, 25)
        }
        Ok(Ok(None)) => count
        Ok(Err(_)) => count
        Err(_) => collect(input, count, wait + wait / 4 + 1)
      }
    }
  }
}

fn main() {
  let total = collect(file::stdin(), 0, 25)
  io::println("total {total}")
}
"#;

/// How many lines the timed loops are given, one every
/// [`SLOW_LINE_GAP`].
const SLOW_LINES: usize = 40;

/// The gap between two lines written to a timed loop: long enough that
/// many timeouts fire while a read waits, some of them while its line
/// arrives.
const SLOW_LINE_GAP: Duration = Duration::from_millis(3);

/// Runs a timed loop at every thread count, writing [`SLOW_LINES`] lines
/// slowly, and checks that every line arrived once and in order.
fn every_line_arrives_once(name: &str, program: &str) {
    let dir = package(name, &[], program);
    for threads in THREADS {
        let mut child = Running::start(&dir, threads);
        for index in 1..=SLOW_LINES {
            child.write(&format!("line {index}\n"));
            std::thread::sleep(SLOW_LINE_GAP);
        }
        let (status, lines) = child.finish();
        let mut expected: Vec<String> = (1..=SLOW_LINES)
            .map(|index| format!("got line {index}"))
            .collect();
        expected.push(format!("total {SLOW_LINES}"));
        assert_eq!(lines, expected, "CHEBY_THREADS={threads}");
        assert_eq!(status, Some(0), "CHEBY_THREADS={threads}");
    }
}

/// D-1065, D-1000 (the wave-5 session's Open item): `io::read_line`
/// returns its kernel's `Ok` with no call after the kernel, so a timeout
/// that fires while the kernel returns a line cannot drop it, and a timeout
/// while a refill waits leaves the refill's line for the next read: every
/// line written slowly to a loop of timed reads arrives once and in order.
#[test]
fn stdin_mix_timed_reads_lose_no_line() {
    every_line_arrives_once("timed_read_loop", TIMED_READ_LOOP);
}

/// D-1065, D-1071: the same through a `stdin()` handle, whose wrapper
/// calls nothing after its kernel either.
#[test]
fn stdin_mix_timed_handle_reads_lose_no_line() {
    every_line_arrives_once("timed_handle_read_loop", TIMED_HANDLE_READ_LOOP);
}
