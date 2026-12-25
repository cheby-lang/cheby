//! Tests that run themselves in a child process.

use std::io::Read as _;
use std::process::Command;

/// Runs the test `name` of this binary in a child process with `variable`
/// set, its standard output and error on one pipe, so that what it wrote
/// comes back in the order of its writes; returns that text once the child
/// has succeeded.
pub(crate) fn run_with_one_pipe(name: &str, variable: &str) -> String {
    let (mut reader, writer) = std::io::pipe().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--nocapture", "--test-threads=1", "-q"])
        .env(variable, "1")
        .stdout(writer.try_clone().unwrap())
        .stderr(writer);
    let mut child = command.spawn().unwrap();
    // It holds the pipe's writing ends, which must close with the child.
    drop(command);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(child.wait().unwrap().success(), "{text}");
    text
}
