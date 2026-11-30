//! The T3 server on this Mac: finding it, pairing with it through the `t3`
//! CLI, and running one that tern supervises.
//!
//! What to do and when is decided in `tern_client::local_server`. This
//! module runs the processes. Everything here blocks, so it runs off the UI
//! thread.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tern_client::Endpoint;
use tern_client::local_server::{self, Found, Restarts};
use tern_client::pairing::{self, PairingError, PairingTarget};

use crate::docker::{error_text, is_executable};

/// How long `t3 --version` may take.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// How long minting a pairing code may take. The CLI opens the server's
/// database, which can take a while on a cold start.
const PAIR_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a stopping server has to end before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How often the supervisor looks at its server.
const WATCH_INTERVAL: Duration = Duration::from_millis(250);

/// The T3 home tern looks in, as the `t3` CLI picks it.
pub fn t3_home() -> Option<PathBuf> {
    let t3code_home = std::env::var("T3CODE_HOME").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    local_server::t3_home(t3code_home.as_deref(), home.as_deref())
}

/// The `t3` CLI to run: the `chosen` path when it can run, else the first
/// found on `PATH` or where the usual installers put it.
pub fn locate_cli(chosen: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    local_server::cli_candidates(
        chosen,
        path.as_deref(),
        home.as_deref(),
        t3_home().as_deref(),
    )
    .into_iter()
    .find(|candidate| is_executable(candidate))
}

/// The path the user chose, as tern reads it, `~/` included.
pub fn chosen_path(chosen: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    local_server::cli_candidates(Some(chosen), None, home.as_deref(), None)
        .into_iter()
        .next()
}

/// Why a chosen CLI cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Missing,
    NotExecutable,
    /// What running it said.
    Failed(String),
}

/// Checks the CLI at `path` with `t3 --version`, and returns its version.
pub fn check(path: &Path) -> Result<String, CheckError> {
    if !is_executable(path) {
        return Err(if path.exists() {
            CheckError::NotExecutable
        } else {
            CheckError::Missing
        });
    }
    let mut command = Command::new(path);
    command.arg("--version");
    let output = run(command, CHECK_TIMEOUT).map_err(CheckError::Failed)?;
    local_server::parse_version(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| CheckError::Failed(error_text(&output.stderr, &output.stdout)))
}

/// Runs `command` to its end, or kills it after `timeout`.
fn run(mut command: Command, timeout: Duration) -> Result<std::process::Output, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    // Read as it goes, so a full pipe cannot stall the CLI.
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timed out".to_owned());
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// What tern found on this Mac.
#[derive(Debug, Clone, Default)]
pub struct Look {
    /// The T3 home it looked in.
    pub t3_home: Option<PathBuf>,
    /// The `t3` CLI.
    pub cli: Option<PathBuf>,
    /// The server running on the T3 home.
    pub found: Option<Found>,
    /// With none found there, a server answering on the default port.
    pub default_address: Option<String>,
}

/// Looks for the CLI and a running server.
pub fn look(chosen_cli: Option<&str>) -> Look {
    let t3_home = t3_home();
    let found = t3_home.as_deref().and_then(local_server::find);
    let default_address = match found {
        Some(_) => None,
        None => local_server::probe_port(probed_port()),
    };
    Look {
        cli: locate_cli(chosen_cli),
        t3_home,
        found,
        default_address,
    }
}

/// The port where a server tern cannot pair with on its own may answer.
fn probed_port() -> u16 {
    // Debug builds can look elsewhere, to test beside a server on the
    // default port.
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("TERN_PROBE_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
    {
        return port;
    }
    local_server::DEFAULT_PORT
}

/// Why pairing on its own failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairError {
    /// The CLI would not mint a code, with what it said.
    Cli(String),
    /// The server would not trade the code for a session.
    Pairing(PairingError),
}

/// Pairs with `found`, the server running on `t3_home`: mints a one-time
/// code with the CLI and trades it for a session, as the connect form does.
pub fn pair(cli: &Path, t3_home: &Path, found: &Found) -> Result<Endpoint, PairError> {
    let mut command = Command::new(cli);
    command
        .args(local_server::pairing_args(t3_home))
        // The desktop app's launcher falls back to its own T3 home without it.
        .env("T3CODE_HOME", t3_home);
    let output = run(command, PAIR_TIMEOUT).map_err(PairError::Cli)?;
    let code = local_server::parse_pairing_code(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| PairError::Cli(error_text(&output.stderr, &output.stdout)))?;
    let target = PairingTarget {
        http_origin: found.http_origin.clone(),
        code,
    };
    pairing::pair(&target, local_server::CLIENT_LABEL).map_err(PairError::Pairing)
}

/// Where the server tern runs writes its output.
pub fn log_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/local-server.log"))
}

/// What the server tern runs does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerEvent {
    /// It started, or started again after a crash.
    Started,
    /// It exited on its own, and starts again after a while.
    Exited,
    /// It would not start, or kept crashing, so tern stopped trying.
    Failed(String),
}

enum Control {
    /// Stop the server.
    Stop,
    /// Leave the server running past tern.
    Release,
}

/// The server tern runs. It restarts the server when it crashes, and stops
/// it when dropped.
pub struct Supervisor {
    control: mpsc::Sender<Control>,
    /// The port the server runs on, which a restart takes again, so tern
    /// finds it where it was.
    port: Arc<Mutex<Option<u16>>>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    /// Runs `cli serve` on `t3_home` and `port`, or a port the server picks,
    /// its output going to `log`, and reports on `events`.
    pub fn start(
        cli: PathBuf,
        t3_home: PathBuf,
        port: Option<u16>,
        log: PathBuf,
        events: tokio::sync::mpsc::UnboundedSender<ServerEvent>,
    ) -> Self {
        let (control, commands) = mpsc::channel();
        let port = Arc::new(Mutex::new(port));
        let ports = port.clone();
        let thread = std::thread::Builder::new()
            .name("tern-local-server".into())
            .spawn(move || supervise(&cli, &t3_home, &ports, &log, &commands, &events))
            .expect("failed to start the local server's thread");
        Self {
            control,
            port,
            thread: Some(thread),
        }
    }

    /// Keeps the server on `port` when it starts again, as when it picked
    /// that port itself.
    pub fn pin_port(&self, port: u16) {
        if let Ok(mut pinned) = self.port.lock() {
            *pinned = Some(port);
        }
    }

    /// Ends supervising as tern quits: stops the server, or with `keep`
    /// leaves it running. Waits for the server to stop.
    pub fn finish(mut self, keep: bool) {
        let _ = self.control.send(if keep {
            Control::Release
        } else {
            Control::Stop
        });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
    }
}

/// The log, shared by the threads that copy the server's output into it.
type Log = Arc<Mutex<Option<File>>>;

fn write_log(log: &Log, line: &str) {
    if let Ok(mut file) = log.lock()
        && let Some(file) = file.as_mut()
    {
        let _ = writeln!(file, "{line}");
    }
}

fn open_log(path: &Path) -> Log {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let file = OpenOptions::new().create(true).append(true).open(path).ok();
    Arc::new(Mutex::new(file))
}

/// Copies `pipe` into the log a line at a time, with pairing codes hidden.
fn copy_output(pipe: Option<impl Read + Send + 'static>, log: Log) {
    let Some(pipe) = pipe else {
        return;
    };
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let Ok(line) = line else {
                break;
            };
            if let Some(line) = local_server::redact(&line) {
                write_log(&log, &line);
            }
        }
    });
}

/// Whether nothing listens on `port` on this Mac.
pub fn is_port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn spawn(cli: &Path, t3_home: &Path, port: Option<u16>, log: &Log) -> std::io::Result<Child> {
    let mut child = Command::new(cli)
        .args(local_server::serve_args(t3_home, port))
        .env("T3CODE_HOME", t3_home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own group, so a Ctrl-C meant for tern in a terminal leaves it
        // to tern to stop.
        .process_group(0)
        .spawn()?;
    copy_output(child.stdout.take(), log.clone());
    copy_output(child.stderr.take(), log.clone());
    Ok(child)
}

/// Asks the server to stop, and kills it if it does not in time.
fn stop(child: &mut Child) {
    let _ = Command::new("/bin/kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let deadline = Instant::now() + STOP_GRACE;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn supervise(
    cli: &Path,
    t3_home: &Path,
    port: &Mutex<Option<u16>>,
    log_path: &Path,
    commands: &mpsc::Receiver<Control>,
    events: &tokio::sync::mpsc::UnboundedSender<ServerEvent>,
) {
    let log = open_log(log_path);
    let mut restarts = Restarts::default();
    loop {
        let started = Instant::now();
        write_log(&log, &format!("tern: starting {} serve", cli.display()));
        let port = port.lock().ok().and_then(|port| *port);
        let mut child = match spawn(cli, t3_home, port, &log) {
            Ok(child) => child,
            Err(error) => {
                let _ = events.send(ServerEvent::Failed(error.to_string()));
                return;
            }
        };
        let _ = events.send(ServerEvent::Started);
        let status = loop {
            match commands.recv_timeout(WATCH_INTERVAL) {
                Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    write_log(&log, "tern: stopping the server");
                    stop(&mut child);
                    return;
                }
                Ok(Control::Release) => {
                    write_log(
                        &log,
                        "tern: quit and left the server running; its output is not logged from here",
                    );
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Ok(Some(status)) = child.try_wait() {
                        break status;
                    }
                }
            }
        };
        write_log(&log, &format!("tern: the server exited ({status})"));
        let Some(delay) = restarts.after_exit(started.elapsed()) else {
            let _ = events.send(ServerEvent::Failed(status.to_string()));
            return;
        };
        let _ = events.send(ServerEvent::Exited);
        match commands.recv_timeout(delay) {
            Ok(Control::Stop | Control::Release) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
