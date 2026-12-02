//! `tern-server --exit-with-stdin` goes when the app that started it goes.

use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Far longer than it takes, so a busy CI machine does not fail it.
const PATIENCE: Duration = Duration::from_secs(10);

fn proxy(base_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tern-server"));
    command
        .args([
            "--listen",
            "127.0.0.1:0",
            "--upstream",
            "http://127.0.0.1:9",
        ])
        .arg("--base-dir")
        .arg(base_dir)
        .arg("--exit-with-stdin");
    command
}

/// Reads up to the line the proxy prints once it listens.
fn listening(stdout: ChildStdout) -> BufReader<ChildStdout> {
    let mut stdout = BufReader::new(stdout);
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(line.starts_with("tern-server listening on "), "{line}");
    stdout
}

/// How `child` ended, if it ends in time.
fn ends(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

#[test]
fn it_stops_when_the_app_dies_and_takes_standard_error_with_it() {
    let scratch = tempfile::tempdir().unwrap();
    let mut server = proxy(scratch.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _stdout = listening(server.stdout.take().unwrap());
    let mut stderr = BufReader::new(server.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("forwarding") {
        line.clear();
        assert!(stderr.read_line(&mut line).unwrap() > 0);
    }
    // As when the app is killed: both pipes close at once, so the line it
    // logs on the way out has nowhere to go.
    drop(stderr);
    drop(server.stdin.take());
    let status = ends(&mut server).expect("tern-server outlived the app");
    assert!(status.success(), "{status}");
}
