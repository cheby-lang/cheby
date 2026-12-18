//! Running tests on JS hosts (D-2262): the parent's side.
//!
//! The parent starts up to `-j N` host processes. Each takes whole modules
//! and runs their tests one at a time (`runtime-js/testhost.mjs`, which has
//! the protocol). The parent gives the results on in the order of the tests,
//! each with its output in write order. A host that ends early fails the
//! test that it ran, and a new one takes the tests it had left.

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;

use cheby_iface::Ice;
use cheby_runtime::capture::{Chunk, Stream};
use cheby_runtime::file::TestRoot;
use cheby_runtime::property::{Recorded, RecordedTarget, SessionInit, SessionResults, Verdict};
use serde_json::{Value, json};

use super::host::{self, Host};
use super::output::{self, Tree};
use super::test_build::WATCH;
use crate::test::TestOutcome;
use crate::{Cache, Error};

/// The compiled tests of a package, and the host that runs them.
pub(crate) struct Program {
    host: PathBuf,
    files: Files,
}

/// Where the program's files are.
enum Files {
    /// In the cache, under the hash of what they hold.
    Cached(PathBuf),
    /// Not written yet: no cache outlives the command's build.
    Held(Tree),
}

/// What one test gave: its place among the tests, its outcome and its output.
pub(crate) type Sink<'s> = dyn FnMut(usize, TestOutcome, Vec<Chunk>) -> io::Result<()> + 's;

/// How a run ended.
pub(crate) enum End {
    /// Every test ran. The results of the tests' sessions, in their order.
    Done(Vec<SessionResults>),
    /// The sink could not write, so the run stopped (D-834).
    WriteFailed,
}

/// The tests to run, as the program was built with.
pub(crate) struct Job<'a> {
    /// `env::program_name()` in the tests (D-369, D-578).
    pub package: &'a str,
    /// The session of each test (D-1830).
    pub sessions: &'a [SessionInit],
    /// How many tests each module has, in the tests' order.
    pub modules: &'a [usize],
    /// At most this many hosts at once.
    pub hosts: usize,
}

impl Program {
    /// The program of `files` for `host`, which must be on `PATH`.
    ///
    /// # Errors
    ///
    /// A tool error for a host that is missing or too old, and when the
    /// cache cannot be written.
    pub(crate) fn new(host: Host, files: Tree, cache: Option<&Cache>) -> Result<Self, Error> {
        let host = host::find(host)?;
        let files = match cache.filter(|cache| !cache.store.is_temporary()) {
            Some(cache) => Files::Cached(output::in_cache(cache, &files)?),
            None => Files::Held(files),
        };
        Ok(Self { host, files })
    }

    /// Runs the tests of `job` and gives each to `sink`, in order.
    ///
    /// # Errors
    ///
    /// When a host does not start or cannot run tests.
    pub(crate) fn run(&self, job: &Job<'_>, sink: &mut Sink<'_>) -> Result<End, Error> {
        // What the tests and this run leave is removed with it (D-1067).
        let root = TestRoot::create().map_err(|e| cannot_prepare(&e))?;
        let root = root
            .path()
            .ok_or_else(|| Ice::new("a run without a root"))?;
        let place = Place::new(&root)?;
        let dir = match &self.files {
            Files::Cached(dir) => dir.clone(),
            Files::Held(tree) => {
                let dir = place.0.join("program");
                output::write_tree(&dir, tree)?;
                dir
            }
        };
        let modules = ranges(job.modules);
        let marker = marker();
        let file = place.write_job(job, &modules, &marker, &dir)?;
        let mut command = host::command(&self.host, &dir, job.package, &[]);
        command
            .arg(&file)
            .env("CHEBY_TEMP_ROOT", &root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (events, inbox) = mpsc::channel();
        let mut pool = Pool {
            command,
            marker,
            modules: modules
                .into_iter()
                .map(|(_, last)| Module { last, taken: false })
                .collect(),
            slots: job.sessions.iter().map(|_| Slot::Waiting).collect(),
            results: vec![SessionResults::default(); job.sessions.len()],
            hosts: Vec::new(),
            events,
        };
        for _ in 0..job.hosts.clamp(1, job.modules.len().max(1)) {
            pool.start(None)?;
        }
        let mut next = 0;
        loop {
            while let Some(slot) = pool.slots.get_mut(next) {
                let Slot::Ended(..) = slot else { break };
                if let Slot::Ended(outcome, chunks) = std::mem::replace(slot, Slot::Given)
                    && sink(next, outcome, chunks).is_err()
                {
                    return Ok(End::WriteFailed);
                }
                next = next.saturating_add(1);
            }
            if pool.hosts.iter().all(|host| host.open == 0) {
                break;
            }
            let event = inbox
                .recv()
                .map_err(|_| Ice::new("the channel of the test hosts closed"))?;
            pool.handle(event)?;
        }
        if next < pool.slots.len() {
            return Err(Ice::new("a test host took tests and did not run them").into());
        }
        Ok(End::Done(std::mem::take(&mut pool.results)))
    }
}

fn cannot_prepare(e: &io::Error) -> Error {
    Error::new(format!("cannot prepare the tests' run: {e}"))
}

/// The first test of each module and the one after its last.
fn ranges(modules: &[usize]) -> Vec<(usize, usize)> {
    let mut first: usize = 0;
    modules
        .iter()
        .map(|len| {
            let last = first.saturating_add(*len);
            (std::mem::replace(&mut first, last), last)
        })
        .collect()
}

/// What starts each message of a host. Foreign code that writes to standard
/// output itself must not write it by chance.
fn marker() -> String {
    format!("\u{1e}{:016x} ", RandomState::new().build_hasher().finish())
}

/// The directory of a run's own files, beside the tests' scratch directories.
struct Place(PathBuf);

impl Place {
    fn new(root: &Path) -> Result<Self, Error> {
        let dir = (0_u32..)
            .map(|n| root.join(format!("run-{n}")))
            .find_map(|dir| match fs::create_dir(&dir) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                made => Some(made.map(|()| dir)),
            })
            .ok_or_else(|| Ice::new("no directory for a run"))?
            .map_err(|e| cannot_prepare(&e))?;
        fs::create_dir(dir.join("claims")).map_err(|e| cannot_prepare(&e))?;
        Ok(Self(dir))
    }

    /// Writes the file that tells the hosts what to run from the build in
    /// `dir`.
    fn write_job(
        &self,
        job: &Job<'_>,
        modules: &[(usize, usize)],
        marker: &str,
        dir: &Path,
    ) -> Result<PathBuf, Error> {
        let sessions: Vec<Value> = job.sessions.iter().map(session).collect();
        let text = json!({
            "marker": marker,
            // Its end is the end of the hosts (runtime-js/testwatch.mjs).
            "parent": std::process::id(),
            "watch": dir.join(WATCH),
            "claims": self.0.join("claims"),
            "name": job.package,
            "modules": modules,
            "sessions": sessions,
        });
        let file = self.0.join("job.json");
        fs::write(&file, text.to_string()).map_err(|e| cannot_prepare(&e))?;
        Ok(file)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // What stays goes with the run's root.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A session, as `std/property.mjs` reads it.
pub(crate) fn session(init: &SessionInit) -> Value {
    let entries: Vec<Value> = init
        .entries
        .iter()
        .map(|e| json!({ "index": e.index, "property": e.property, "token": e.token }))
        .collect();
    json!({ "seed": init.seed, "cases": init.cases, "name": init.name, "entries": entries })
}

/// Where a test stands.
enum Slot {
    Waiting,
    Ended(TestOutcome, Vec<Chunk>),
    /// Given to the sink.
    Given,
}

/// A module's tests.
struct Module {
    last: usize,
    /// Whether a host has begun one of them.
    taken: bool,
}

/// The hosts of a run. They are ended when it goes.
struct Pool {
    /// Starts a host.
    command: Command,
    marker: String,
    modules: Vec<Module>,
    slots: Vec<Slot>,
    results: Vec<SessionResults>,
    hosts: Vec<Running>,
    events: mpsc::Sender<Event>,
}

/// One host process.
struct Running {
    child: Child,
    /// How many of its two streams are open.
    open: u8,
    /// What it wrote and nobody has read as a message yet.
    unread: Vec<u8>,
    /// The test that it runs, and the one that it ran last.
    test: Option<usize>,
    last: Option<usize>,
    /// The output of that test so far, or what it wrote outside any.
    chunks: Vec<Chunk>,
}

/// What a host did: bytes on a stream, or none at its end.
struct Event {
    host: usize,
    stream: Stream,
    bytes: Vec<u8>,
}

impl Pool {
    /// Starts a host, which goes on with the test `from` first.
    fn start(&mut self, from: Option<usize>) -> Result<(), Error> {
        let mut child = match from {
            None => self.command.spawn(),
            Some(from) => {
                let mut command = Command::new(self.command.get_program());
                command.args(self.command.get_args()).arg(from.to_string());
                for (name, value) in self.command.get_envs() {
                    if let Some(value) = value {
                        command.env(name, value);
                    }
                }
                command
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
            }
        }
        .map_err(|e| {
            let program = self.command.get_program().display();
            Error::new(format!("cannot run `{program}`: {e}"))
        })?;
        let host = self.hosts.len();
        if let Some(stream) = child.stdout.take() {
            read(stream, host, Stream::Stdout, self.events.clone());
        }
        if let Some(stream) = child.stderr.take() {
            read(stream, host, Stream::Stderr, self.events.clone());
        }
        self.hosts.push(Running {
            child,
            open: 2,
            unread: Vec::new(),
            test: None,
            last: None,
            chunks: Vec::new(),
        });
        Ok(())
    }

    fn handle(&mut self, event: Event) -> Result<(), Error> {
        let Some(host) = self.hosts.get_mut(event.host) else {
            return Ok(());
        };
        if event.bytes.is_empty() {
            host.open = host.open.saturating_sub(1);
            return if host.open == 0 {
                self.ended(event.host)
            } else {
                Ok(())
            };
        }
        if event.stream == Stream::Stderr {
            host.chunks.push(Chunk::Write(Stream::Stderr, event.bytes));
            return Ok(());
        }
        host.unread.extend(event.bytes);
        for part in parts(&mut host.unread, self.marker.as_bytes()) {
            let message: Value = match part {
                Part::Raw(bytes) => {
                    host.chunks.push(Chunk::Write(Stream::Stdout, bytes));
                    continue;
                }
                Part::Message(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| Ice::new(format!("a message of a test host: {e}")))?,
            };
            if let Some(text) = message.get("refused").and_then(Value::as_str) {
                return Err(Error::new(text.to_owned()));
            }
            if let Some(i) = index(message.get("begin")) {
                host.test = Some(i);
                host.chunks.clear();
                if let Some(module) = self.modules.iter_mut().find(|m| i < m.last) {
                    module.taken = true;
                }
            } else if let Some(i) = index(message.get("end")) {
                host.last = host.test.take();
                let outcome = match message.get("failure").and_then(Value::as_str) {
                    Some(text) => TestOutcome::Failed(text.to_owned()),
                    None => TestOutcome::Passed,
                };
                if let Some(results) = self.results.get_mut(i) {
                    *results = message.get("session").map_or_default(session_results);
                }
                if let Some(slot) = self.slots.get_mut(i) {
                    *slot = Slot::Ended(outcome, std::mem::take(&mut host.chunks));
                }
            } else {
                host.wrote(&message);
            }
        }
        Ok(())
    }

    /// The host `i` has ended: the test that it ran fails, and a new one
    /// takes what it left.
    fn ended(&mut self, i: usize) -> Result<(), Error> {
        let Some(host) = self.hosts.get_mut(i) else {
            return Ok(());
        };
        let status = host
            .child
            .wait()
            .map_err(|e| Error::new(format!("cannot wait for a test host: {e}")))?;
        let raw = std::mem::take(&mut host.unread);
        if !raw.is_empty() {
            host.chunks.push(Chunk::Write(Stream::Stdout, raw));
        }
        let mut chunks = std::mem::take(&mut host.chunks);
        if let Some(test) = host.test.take() {
            host.last = Some(test);
            let text = format!("the JavaScript host ended with {}\n", describe(status));
            if let Some(slot) = self.slots.get_mut(test) {
                *slot = Slot::Ended(TestOutcome::Failed(text), chunks);
            }
        } else if host.last.is_none() && !status.success() {
            // It did not come to a test, and the next one would not either.
            chunks.retain(|chunk| matches!(chunk, Chunk::Write(Stream::Stderr, _)));
            let said: Vec<u8> = chunks.into_iter().flat_map(bytes_of).collect();
            return Err(Error::new(format!(
                "the JavaScript host ended with {} before it ran a test\n{}",
                describe(status),
                String::from_utf8_lossy(&said).trim_end()
            )));
        }
        let left = host.last.and_then(|last| {
            let next = last.checked_add(1)?;
            let module = self.modules.iter().find(|m| last < m.last)?;
            (next < module.last).then_some(next)
        });
        // Also a host that ended well may have left modules: it ends after a
        // test that keeps it alive (runtime-js/testhost.mjs).
        if left.is_some() || (host.last.is_some() && self.modules.iter().any(|m| !m.taken)) {
            self.start(left)?;
        }
        Ok(())
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for host in &mut self.hosts {
            if host.open > 0 {
                let _ = host.child.kill();
                let _ = host.child.wait();
            }
        }
    }
}

/// A part of what a host wrote to its standard output.
#[derive(Debug, PartialEq, Eq)]
enum Part {
    /// What foreign code wrote itself.
    Raw(Vec<u8>),
    /// The JSON of a message.
    Message(Vec<u8>),
}

/// Takes from `unread` the parts that are whole: a message with its line
/// ending, and what stands before one.
fn parts(unread: &mut Vec<u8>, marker: &[u8]) -> Vec<Part> {
    let mut out = Vec::new();
    let mut taken: usize = 0;
    loop {
        let rest = unread.get(taken..).unwrap_or_default();
        let found = rest.windows(marker.len()).position(|bytes| bytes == marker);
        let Some((raw, message)) = found.and_then(|at| rest.split_at_checked(at)) else {
            break;
        };
        if !raw.is_empty() {
            out.push(Part::Raw(raw.to_vec()));
            taken = taken.saturating_add(raw.len());
        }
        let Some(end) = message.iter().position(|&byte| byte == b'\n') else {
            break;
        };
        let json = message.get(marker.len()..end).unwrap_or_default();
        out.push(Part::Message(json.to_vec()));
        taken = taken.saturating_add(end).saturating_add(1);
    }
    unread.drain(..taken);
    out
}

impl Running {
    /// The test wrote to a stream.
    fn wrote(&mut self, message: &Value) {
        for (key, stream, is_text) in [
            ("stdout", Stream::Stdout, true),
            ("stderr", Stream::Stderr, true),
            ("stdoutBytes", Stream::Stdout, false),
            ("stderrBytes", Stream::Stderr, false),
        ] {
            let Some(text) = message.get(key).and_then(Value::as_str) else {
                continue;
            };
            let bytes = if is_text {
                text.as_bytes().to_vec()
            } else {
                text.chars().filter_map(|c| u8::try_from(c).ok()).collect()
            };
            // The host writes an unfinished line only at a flush (D-346).
            let is_flushed = stream == Stream::Stdout && bytes.last() != Some(&b'\n');
            self.chunks.push(Chunk::Write(stream, bytes));
            if is_flushed {
                self.chunks.push(Chunk::Flush);
            }
        }
    }
}

/// Sends what `stream` gives to the pool, from a thread of its own.
fn read(
    mut stream: impl Read + Send + 'static,
    host: usize,
    kind: Stream,
    events: mpsc::Sender<Event>,
) {
    std::thread::spawn(move || {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let len = match stream.read(&mut buffer) {
                Ok(len) => len,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => 0,
            };
            let bytes = buffer.get(..len).unwrap_or_default().to_vec();
            let event = Event {
                host,
                stream: kind,
                bytes,
            };
            if events.send(event).is_err() || len == 0 {
                return;
            }
        }
    });
}

fn bytes_of(chunk: Chunk) -> Vec<u8> {
    match chunk {
        Chunk::Write(_, bytes) => bytes,
        Chunk::Flush => Vec::new(),
    }
}

/// `status 1`, or `signal 9`.
fn describe(status: ExitStatus) -> String {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return format!("signal {signal}");
    }
    format!("status {}", status.code().unwrap_or(1))
}

fn index(value: Option<&Value>) -> Option<usize> {
    usize::try_from(value?.as_u64()?).ok()
}

/// What a test's properties recorded (`std/property.mjs`).
fn session_results(session: &Value) -> SessionResults {
    let list = |key: &str| -> &[Value] {
        session
            .get(key)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    };
    SessionResults {
        started: session
            .get("started")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        verdicts: list("verdicts")
            .iter()
            .filter_map(|v| {
                let verdict = match v.get("verdict")?.as_str()? {
                    "passed" => Verdict::Passed,
                    "failed" => Verdict::Failed,
                    _ => Verdict::Unfollowable,
                };
                Some((index(v.get("index"))?, verdict, strings(v.get("draws"))))
            })
            .collect(),
        recorded: list("recorded")
            .iter()
            .filter_map(|r| {
                Some(Recorded {
                    property: r.get("property")?.as_i64()?,
                    token: r.get("token")?.as_str()?.to_owned(),
                    draws: strings(r.get("draws")),
                    replaces: index(r.get("replaces")),
                    target: match r.get("target").and_then(Value::as_str) {
                        Some("native") => Some(RecordedTarget::Native),
                        Some(_) => Some(RecordedTarget::Js),
                        None => None,
                    },
                })
            })
            .collect(),
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|text| text.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Part, parts, ranges};

    #[test]
    fn messages_are_found_among_what_foreign_code_writes() {
        let mut unread = b"\x1em {\"begin\":0}\nraw\n\x1em {}\nhalf\x1em {\"".to_vec();
        let message = |text: &str| Part::Message(text.as_bytes().to_vec());
        let raw = |text: &str| Part::Raw(text.as_bytes().to_vec());
        assert_eq!(
            parts(&mut unread, b"\x1em "),
            [
                message("{\"begin\":0}"),
                raw("raw\n"),
                message("{}"),
                raw("half")
            ]
        );
        unread.extend(b"stdout\":\"a\"}\n");
        assert_eq!(
            parts(&mut unread, b"\x1em "),
            [message("{\"stdout\":\"a\"}")]
        );
        assert_eq!(unread, b"");
    }

    #[test]
    fn the_modules_follow_each_other() {
        assert_eq!(ranges(&[2, 1, 3]), [(0, 2), (2, 3), (3, 6)]);
    }
}
