//! `--watch` on `cheby check`, `cheby run` and `cheby test` (D-3289 to
//! D-3293): runs the command, and again after each change of its sources,
//! until Ctrl-C.
//!
//! - **A run** is a process of its own, this `cheby` with this process's
//!   arguments but for the flag, since a program may end its process
//!   (D-1023). It has this process's streams, and on Unix its process group,
//!   so it can read from the terminal.
//! - **Events.** One channel brings all that the loop waits for: `notify`
//!   saw something in a watched directory, the run has ended, or the user
//!   wants to stop ([`signals`]). So nothing is polled.
//! - **Changes.** An event of `notify` only says when to look. What changed
//!   is settled by the stamps of the files ([`cheby_driver::watched`]), taken
//!   after the directories are watched and before the run starts, so that no
//!   change falls between. Most events change none: a build reads the
//!   sources, and `cheby test` writes `cheby.failures` beside them.
//! - **Stopping a run** asks it first, as SIGTERM does, and kills it after
//!   [`GRACE`] (D-3291).

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::io::IsTerminal as _;
use std::path::PathBuf;
use std::process::{Child, Command as Process, ExitCode, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use cheby_driver::watched::{Dir, Inputs, first_change};
use notify::Watcher as _;

use crate::{Command, Format, Out, single, work, write_stderr};

mod signals;

/// How long a run has to end once it was asked to (D-3291).
const GRACE: Duration = Duration::from_secs(5);

/// A change is looked at once nothing more came for this long, so that the
/// files an editor saves together start one run.
const QUIET: Duration = Duration::from_millis(50);

/// The longest wait for [`QUIET`].
const SETTLED: Duration = Duration::from_millis(500);

/// Clears the screen and goes to its first line. What was on it stays in the
/// scrollback of the terminals that keep it.
const CLEAR: &str = "\x1b[2J\x1b[H";

/// What the loop waits for.
#[derive(Debug)]
enum Event {
    /// Something happened in a watched directory.
    Touched,
    /// `notify` cannot go on.
    Blind(String),
    /// The run has ended.
    Ended,
    /// The user wants to stop.
    Stop(Stop),
}

/// What asked the watcher to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// Ctrl-C.
    Interrupt,
    /// SIGTERM.
    #[cfg_attr(windows, expect(dead_code, reason = "Windows has no SIGTERM"))]
    Terminate,
}

impl Stop {
    /// The status of a process that the signal ended, as a shell gives it.
    fn code(self) -> ExitCode {
        ExitCode::from(match self {
            Self::Interrupt => 130,
            Self::Terminate => 143,
        })
    }

    /// Whether the run has the same signal already: on Unix the terminal
    /// sends Ctrl-C to both. To ask again would end a program that is
    /// closing what it holds (D-1073).
    const fn reached_the_run(self) -> bool {
        cfg!(unix) && matches!(self, Self::Interrupt)
    }
}

/// The command and its argument for a file when `command` has `--watch`.
pub(crate) fn asked(command: &Command) -> Option<(&'static str, Option<&str>)> {
    if let Command::Check {
        watch: true, file, ..
    } = command
    {
        // Any argument of `check` is a file, so a wrong one is refused here.
        Some(("check", file.as_deref()))
    } else if let Command::Run {
        watch: true,
        module_path,
        ..
    } = command
    {
        Some(("run", file_of(module_path.as_deref())))
    } else if let Command::Test {
        watch: true,
        filter,
        ..
    } = command
    {
        Some(("test", file_of(filter.as_deref())))
    } else {
        None
    }
}

/// `arg` when it is a file where a module path or a filter may stand.
fn file_of(arg: Option<&str>) -> Option<&str> {
    arg.filter(|arg| single::names_file(arg))
}

/// Runs this process's command, `command`, until the user stops it. It
/// works on `file`, or on the package around the working directory.
pub(crate) fn watch(out: Out, command: &str, file: Option<&str>) -> ExitCode {
    if file == Some("-") {
        return out.error("`--watch` has no file to watch when the source is on standard input");
    }
    let inputs = match work(out, file, command) {
        Ok(single::Work::Package(root)) => Inputs::package(&root),
        Ok(single::Work::File(loaded)) => Inputs::file(&loaded.file.path),
        Err(code) => return code,
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return out.error(&format!("cannot find the `cheby` that runs: {e}")),
    };
    let (sender, events) = mpsc::channel();
    if let Err(e) = signals::listen(&sender) {
        return out.error(&format!("cannot wait for Ctrl-C: {e}"));
    }
    let mut session = Session {
        out,
        exe,
        args: without_flag(std::env::args_os()),
        inputs,
        sender,
        events,
        waiting: VecDeque::new(),
    };
    match session.follow() {
        Ok(stop) => stop.code(),
        Err(message) => out.error(&message),
    }
}

/// The arguments of a run: `args` without the program's name and without
/// `--watch`. What follows `--` is the program's own.
fn without_flag(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut own = true;
    args.into_iter()
        .skip(1)
        .filter(|arg| {
            own &= arg != "--";
            !own || arg != "--watch"
        })
        .collect()
}

struct Session {
    out: Out,
    exe: PathBuf,
    args: Vec<OsString>,
    inputs: Inputs,
    sender: Sender<Event>,
    events: Receiver<Event>,
    /// Events that came while the session waited for another.
    waiting: VecDeque<Event>,
}

/// The directories that are watched, until it is dropped.
struct Watching {
    dirs: BTreeSet<Dir>,
    _watcher: notify::RecommendedWatcher,
}

impl Session {
    /// Runs the command after each change, until the user stops it.
    ///
    /// # Errors
    ///
    /// The message of a tool error: for a run that cannot start, or
    /// directories that cannot be watched.
    fn follow(&mut self) -> Result<Stop, String> {
        loop {
            self.inputs.refresh();
            let mut watching = self.look()?;
            let stamps = self.inputs.stamps();
            let mut run = Some(self.start()?);
            let changed = loop {
                match self.next() {
                    Event::Ended => {
                        if let Some(mut ended) = run.take() {
                            let status = ended.wait().map_err(|e| cannot_wait(&e))?;
                            let how = describe(status);
                            self.out
                                .note(&format!("note: watching for changes ({how})\n"));
                        }
                    }
                    Event::Stop(stop) => {
                        if let Some(run) = run.take() {
                            self.end(run, !stop.reached_the_run())?;
                        }
                        return Ok(stop);
                    }
                    Event::Blind(message) => {
                        if let Some(run) = run.take() {
                            self.end(run, true)?;
                        }
                        return Err(message);
                    }
                    Event::Touched => {
                        self.settle();
                        // A directory that came is watched before the files
                        // in it are looked at.
                        if self.inputs.dirs() != watching.dirs {
                            watching = self.look()?;
                        }
                        let now = self.inputs.stamps();
                        if let Some(path) = first_change(&stamps, &now) {
                            break self.inputs.shown(path);
                        }
                    }
                }
            };
            if let Some(run) = run.take()
                && let Some(stop) = self.end(run, true)?
            {
                return Ok(stop);
            }
            self.announce(&changed);
        }
    }

    /// Watches the directories of the inputs.
    fn look(&self) -> Result<Watching, String> {
        let sender = self.sender.clone();
        let handler = move |event: notify::Result<notify::Event>| {
            // The session may have ended.
            let _ = sender.send(match event {
                Ok(_) => Event::Touched,
                // A directory went away as it was to be watched.
                Err(e) if is_gone(&e) => Event::Touched,
                Err(e) => Event::Blind(cannot_watch(&e)),
            });
        };
        // Reads are left out: to look at the files is to read directories.
        let config = notify::Config::default().with_event_kinds(notify::EventKindMask::CORE);
        let mut watcher =
            notify::RecommendedWatcher::new(handler, config).map_err(|e| cannot_watch(&e))?;
        let dirs = self.inputs.dirs();
        for dir in &dirs {
            let mode = if dir.recursive {
                notify::RecursiveMode::Recursive
            } else {
                notify::RecursiveMode::NonRecursive
            };
            match watcher.watch(&dir.path, mode) {
                Ok(()) => {}
                // It went away since it was listed, which the directory
                // above it tells.
                Err(_) if !dir.path.is_dir() => {}
                Err(e) => return Err(cannot_watch(&e)),
            }
        }
        Ok(Watching {
            dirs,
            _watcher: watcher,
        })
    }

    /// Starts a run, whose end comes as [`Event::Ended`].
    fn start(&self) -> Result<Child, String> {
        let mut process = Process::new(&self.exe);
        process.args(&self.args);
        signals::prepare(&mut process);
        let mut child = process
            .spawn()
            .map_err(|e| format!("cannot start `{}`: {e}", self.exe.display()))?;
        let sender = self.sender.clone();
        let told = signals::on_end(&child, move || {
            // The session may have ended.
            let _ = sender.send(Event::Ended);
        });
        if let Err(e) = told {
            let _ = child.kill();
            return Err(cannot_wait(&e));
        }
        Ok(child)
    }

    /// The next event.
    fn next(&mut self) -> Event {
        self.waiting.pop_front().unwrap_or_else(|| {
            // The session holds a sender, so the channel stays open.
            self.events
                .recv()
                .unwrap_or_else(|e| Event::Blind(e.to_string()))
        })
    }

    /// Waits until nothing more happens in the watched directories. Other
    /// events are kept for [`Session::next`].
    fn settle(&mut self) {
        let start = Instant::now();
        while start.elapsed() < SETTLED {
            match self.events.recv_timeout(QUIET) {
                Ok(Event::Touched) => {}
                Ok(other) => self.waiting.push_back(other),
                Err(_) => return,
            }
        }
    }

    /// Ends `run`: asks it to when `ask`, and kills it when it still runs
    /// after [`GRACE`], or at once when the user stops the watcher meanwhile,
    /// which is then returned.
    fn end(&mut self, mut run: Child, ask: bool) -> Result<Option<Stop>, String> {
        let start = Instant::now();
        let mut stop = None;
        // Its end may have come while another event was handled.
        let mut ended = false;
        self.waiting.retain(|event| match event {
            Event::Ended => {
                ended = true;
                false
            }
            Event::Stop(asked) => {
                stop = Some(*asked);
                false
            }
            Event::Touched | Event::Blind(_) => true,
        });
        let mut kill = stop.is_some() || (ask && !ended && !signals::ask_to_end(&run));
        while !ended {
            if kill {
                // It may have ended by itself.
                let _ = run.kill();
            }
            let left = GRACE.saturating_sub(start.elapsed());
            // A killed process ends, however long the system takes.
            let event = if kill {
                self.events
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                self.events.recv_timeout(left)
            };
            match event {
                Ok(Event::Ended) => ended = true,
                Ok(Event::Stop(asked)) => {
                    stop = Some(asked);
                    kill = true;
                }
                // The next look at the files sees it.
                Ok(Event::Touched) => {}
                Ok(blind @ Event::Blind(_)) => self.waiting.push_back(blind),
                Err(RecvTimeoutError::Timeout) => kill = true,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        run.wait().map_err(|e| cannot_wait(&e))?;
        Ok(stop)
    }

    /// Parts the next run from the last one: clears a terminal, and elsewhere
    /// names the file that changed (D-3293).
    fn announce(&self, changed: &str) {
        let clears = self.out.format == Format::Text
            && std::io::stderr().is_terminal()
            && std::env::var_os("TERM").is_none_or(|term| term != "dumb");
        if clears {
            write_stderr(CLEAR);
        } else {
            self.out
                .note(&format!("note: {changed} changed, running again\n"));
        }
    }
}

fn cannot_wait(e: &std::io::Error) -> String {
    format!("cannot wait for the run to end: {e}")
}

/// Whether `e` says that a directory is not there.
fn is_gone(e: &notify::Error) -> bool {
    use notify::ErrorKind::{Io, PathNotFound, WatchNotFound};
    matches!(&e.kind, PathNotFound | WatchNotFound)
        || matches!(&e.kind, Io(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn cannot_watch(e: &notify::Error) -> String {
    if matches!(e.kind, notify::ErrorKind::MaxFilesWatch) {
        return "cannot watch for changes: the system watches too many files already; on Linux, \
                raise `fs.inotify.max_user_watches`"
            .to_owned();
    }
    format!("cannot watch for changes: {e}")
}

/// How a run ended.
fn describe(status: ExitStatus) -> String {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return format!("ended by signal {signal}");
    }
    format!("exit status {}", status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    // @decisions: D-3289
    #[test]
    fn a_run_has_the_arguments_but_for_the_flag() {
        let of = |args: &[&str]| without_flag(args.iter().map(OsString::from));
        assert_eq!(
            of(&["cheby", "run", "--watch", "--release"]),
            ["run", "--release"]
        );
        assert_eq!(
            of(&["cheby", "--color=never", "test", "adds", "--watch"]),
            ["--color=never", "test", "adds"]
        );
        // The program's own flag stays.
        assert_eq!(
            of(&["cheby", "run", "--watch", "--", "--watch"]),
            ["run", "--", "--watch"]
        );
    }
}
