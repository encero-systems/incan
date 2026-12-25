//! A child started while a pipe from `pipe_files` is open does not keep the pipe open.

use incan_std_primitives::file::pipe_files;
use std::io::Read;
use std::process::{Command, Stdio};

/// What a fallible test returns.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Started by the test below: run until the input ends.
#[test]
#[ignore = "started as a child process by a_child_does_not_keep_the_pipe_open"]
fn a_child_that_waits() -> TestResult {
    std::io::stdin().read_to_end(&mut Vec::new())?;
    Ok(())
}

/// The end of the file arrives while a child that was started with the pipe open still runs.
#[test]
fn a_child_does_not_keep_the_pipe_open() -> TestResult {
    let (mut reader, writer) = pipe_files()?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["primitive_children::pipes::a_child_that_waits", "--exact", "--ignored"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    drop(writer);
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(reader.read(&mut [0; 8])));
    let read = ended.recv_timeout(std::time::Duration::from_secs(20));
    let running = child.try_wait()?.is_none();
    drop(child.stdin.take());
    child.wait()?;
    assert_eq!(read??, 0);
    assert!(running);
    Ok(())
}
