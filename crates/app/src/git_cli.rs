//! Runs the local `git` CLI for the stashes of a thread's folder on this
//! Mac. The server offers no stash call, so tern runs `git` itself, off the
//! UI thread and with a timeout.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tern_client::stash;

use crate::docker::{CheckError, is_executable};

/// How long checking a chosen CLI may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// The `git` CLI to run: the `chosen` path when it can run, else the first
/// found on `PATH` or where the usual installers put it.
pub fn locate(chosen: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    stash::git_candidates(chosen, path.as_deref(), home.as_deref())
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

/// The path a typed setting names, `~/` read as the home folder.
pub fn chosen_path(chosen: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    stash::git_candidates(Some(chosen), None, home.as_deref())
        .into_iter()
        .next()
}

/// Checks the CLI at `path` with `git --version`, as the settings show it.
/// Blocks for at most a few seconds, so it runs off the UI thread.
pub fn check(path: &Path) -> Result<String, CheckError> {
    if !is_executable(path) {
        return Err(if path.exists() {
            CheckError::NotExecutable
        } else {
            CheckError::Missing
        });
    }
    let output =
        run(path, None, &["--version".to_owned()], CHECK_TIMEOUT).map_err(CheckError::Failed)?;
    stash::parse_version(&output.stdout).ok_or_else(|| {
        let text = if output.stderr.trim().is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        CheckError::Failed(text.trim().to_owned())
    })
}

/// What a finished command printed.
struct Output {
    stdout: String,
    stderr: String,
}

/// Runs `git` with `args` in `cwd`, in English so its output reads the
/// same everywhere, and kills it after `timeout`.
fn run(
    git: &Path,
    cwd: Option<&str>,
    args: &[String],
    timeout: Duration,
) -> Result<Output, String> {
    let mut command = Command::new(git);
    command
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    // Both pipes drain as the command runs, so a long patch cannot fill one
    // and stall it.
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {} timed out", args.join(" ")));
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let _ = status;
    Ok(Output {
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}
