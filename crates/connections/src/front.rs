//! `tern-server` in front of the server on this Mac.
//!
//! tern ships `tern-server` beside its own executable (`docs/server.md`).
//! When it follows the server that runs on the T3 home, it starts
//! `tern-server` on a free loopback port in front of it and connects through
//! it, so what moved to Rust reaches the user. The proxy keeps no
//! credentials: tern's session token passes through to the upstream server,
//! which checks it as before, so tern hands the proxy only addresses.
//!
//! When the proxy cannot start or stops, tern connects to the server
//! directly and says so once. It never waits on the proxy for long.
//!
//! What to do is decided here, GPUI-free. [`Front`] runs the process, and
//! blocks, so it runs off the UI thread.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::local_server::{self, DEFAULT_PORT};

/// The proxy's executable, beside tern's own: in `tern.app/Contents/MacOS`,
/// and in cargo's target folder in development.
pub const BINARY: &str = "tern-server";
/// Where the proxy listens: loopback, on a port the system picks, so it
/// never takes one another program wants.
pub const LISTEN: &str = "127.0.0.1:0";
/// What the proxy prints once it listens, before its address.
const LISTENING: &str = "tern-server listening on http://";
/// How long the proxy may take to listen. It binds in milliseconds.
const READY_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a stopping proxy has to end before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// The proxy beside tern's executable `exe`.
pub fn binary_beside(exe: &Path) -> Option<PathBuf> {
    Some(exe.parent()?.join(BINARY))
}

/// The arguments that run the proxy in front of `upstream`, such as
/// `http://127.0.0.1:3773`, whose base folder is `t3_home`. It stops when
/// tern closes its standard input, so it goes when tern goes, crashes
/// included.
pub fn args(upstream: &str, t3_home: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--listen", LISTEN, "--upstream", upstream, "--base-dir"]
        .map(OsString::from)
        .into();
    args.push(t3_home.into());
    args.push("--exit-with-stdin".into());
    args
}

/// The WebSocket origin to dial the proxy at, from the line it prints once
/// it listens. Only a loopback address is taken.
pub fn parse_listening(line: &str) -> Option<String> {
    let address: std::net::SocketAddr = line.trim().strip_prefix(LISTENING)?.parse().ok()?;
    (address.ip().is_loopback() && address.port() != 0).then(|| format!("ws://{address}"))
}

/// The port the server on the T3 home answers on: the one its runtime file
/// names while it runs, else the one tern's own server took before, else the
/// default port it takes.
pub fn home_port(running: Option<u16>, remembered: Option<u16>) -> u16 {
    running.or(remembered).unwrap_or(DEFAULT_PORT)
}

/// The port the runtime file on `t3_home` names, while a server runs there.
/// Reads one small file and does not ask the server.
pub fn running_port(t3_home: &Path) -> Option<u16> {
    let path = t3_home.join("userdata/server-runtime.json");
    let runtime = local_server::parse_runtime(&std::fs::read_to_string(path).ok()?)?;
    local_server::is_loopback(&runtime.origin).then_some(runtime.port)
}

/// What tern knows when it opens a connection to a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Situation<'a> {
    /// "Connect through tern-server" in Settings.
    pub enabled: bool,
    /// `TERN_SERVER` names the server, for development, and goes as it is.
    pub overridden: bool,
    /// The server's WebSocket origin, as tern keeps it.
    pub origin: &'a str,
    /// The port of the server on the T3 home ([`home_port`]).
    pub home_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Dial the server at its own address.
    Direct,
    /// Start the proxy in front of this HTTP origin and dial through it.
    Front { upstream: String },
}

/// Whether to connect to a server through the proxy. Only the server on
/// this Mac's T3 home goes through it, the one tern pairs with on its own;
/// a server elsewhere, or on this Mac on another port, goes directly.
pub fn plan(situation: &Situation) -> Plan {
    if !situation.enabled || situation.overridden {
        return Plan::Direct;
    }
    let Ok(url) = url::Url::parse(situation.origin) else {
        return Plan::Direct;
    };
    let home = url.scheme() == "ws"
        && local_server::is_loopback(situation.origin)
        && url.port() == Some(situation.home_port);
    match (home, url.host_str()) {
        (true, Some(host)) => Plan::Front {
            upstream: format!("http://{host}:{}", situation.home_port),
        },
        _ => Plan::Direct,
    }
}

/// What happened to the proxy in front of a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Happened {
    /// It listens at this WebSocket origin.
    Ready(String),
    /// It would not start, with why.
    Failed(String),
    /// It exited on its own, with its status.
    Exited(String),
    /// The setting was turned off, or tern quits, and tern stopped it.
    Stopped,
}

/// What tern tells the user about falling back to a direct connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fallback {
    /// The proxy would not start, with why.
    NotStarted(String),
    /// The proxy stopped on its own.
    Stopped,
}

/// Where the connection goes after what happened to the proxy, and when to
/// tell the user. tern says once per launch that it fell back, however
/// many times it does.
#[derive(Debug, Default)]
pub struct Fronts {
    said: bool,
}

impl Fronts {
    /// The proxy's origin to dial, or `None` to dial the server directly,
    /// and the fallback to tell the user about, if any.
    pub fn after(&mut self, happened: Happened) -> (Option<String>, Option<Fallback>) {
        let fallback = match happened {
            Happened::Ready(origin) => return (Some(origin), None),
            Happened::Stopped => return (None, None),
            Happened::Failed(reason) => Fallback::NotStarted(reason),
            Happened::Exited(_) => Fallback::Stopped,
        };
        let say = !std::mem::replace(&mut self.said, true);
        (None, say.then_some(fallback))
    }
}

/// Where the proxy writes its log.
pub fn log_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/tern-server.log"))
}

/// The proxy tern runs. It stops when dropped.
pub struct Front {
    pid: u32,
    /// The proxy stops once this closes.
    stdin: Option<ChildStdin>,
    /// Set before tern stops it, so its exit is not reported.
    stopping: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
}

impl Front {
    /// Starts the proxy at `binary` in front of `upstream`, whose base folder
    /// is `t3_home`, and waits until it listens. Returns it and the
    /// WebSocket origin to dial it at. Its output goes to `log`.
    /// `on_exit` runs with the status if it exits on its own later.
    pub fn start(
        binary: &Path,
        upstream: &str,
        t3_home: &Path,
        log: &Path,
        on_exit: impl FnOnce(String) + Send + 'static,
    ) -> Result<(Self, String), String> {
        if !tern_core::cli::is_executable(binary) {
            return Err(format!("{} is missing", binary.display()));
        }
        let mut child = Command::new(binary)
            .args(args(upstream, t3_home))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own group, so a Ctrl-C meant for tern in a terminal leaves
            // it to tern to stop.
            .process_group(0)
            .spawn()
            .map_err(|error| error.to_string())?;
        let log = open_log(log);
        copy_output(child.stderr.take(), log.clone());
        let (listening, ready) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut listening = Some(listening);
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    if let Some(origin) = parse_listening(&line)
                        && let Some(listening) = listening.take()
                    {
                        let _ = listening.send(origin);
                    }
                    write_log(&log, &line);
                }
            });
        }
        let origin = match ready.recv_timeout(READY_TIMEOUT) {
            Ok(origin) => origin,
            Err(error) => {
                let _ = child.kill();
                let status = child.wait().map(|status| status.to_string());
                return Err(match (error, status) {
                    (mpsc::RecvTimeoutError::Timeout, _) => "it did not listen in time".into(),
                    (_, Ok(status)) => format!("it exited ({status})"),
                    (_, Err(error)) => error.to_string(),
                });
            }
        };
        let stopping = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let front = Self {
            pid: child.id(),
            stdin: child.stdin.take(),
            stopping: stopping.clone(),
            exited: exited.clone(),
        };
        std::thread::Builder::new()
            .name("tern-server-front".into())
            .spawn(move || {
                let status = child.wait();
                exited.store(true, Ordering::SeqCst);
                if !stopping.load(Ordering::SeqCst) {
                    on_exit(status.map_or_else(|error| error.to_string(), |s| s.to_string()));
                }
            })
            .map_err(|error| error.to_string())?;
        Ok((front, origin))
    }

    /// The proxy's process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Stops the proxy and waits a moment for it to end.
    pub fn stop(mut self) {
        self.end();
    }

    fn end(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        // Closing its standard input stops it.
        drop(self.stdin.take());
        let deadline = Instant::now() + STOP_GRACE;
        while !self.exited.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", &self.pid.to_string()])
                    .status();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        if !self.stopping.load(Ordering::SeqCst) {
            self.end();
        }
    }
}

type Log = Arc<std::sync::Mutex<Option<std::fs::File>>>;

fn open_log(path: &Path) -> Log {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = OpenOptions::new().create(true).append(true).open(path).ok();
    Arc::new(std::sync::Mutex::new(file))
}

fn write_log(log: &Log, line: &str) {
    if let Ok(mut file) = log.lock()
        && let Some(file) = file.as_mut()
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Copies `pipe` into the log a line at a time. The proxy never logs a
/// credential, and the same filter as the local server's log hides one
/// anyway.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn situation(origin: &str) -> Situation<'_> {
        Situation {
            enabled: true,
            overridden: false,
            origin,
            home_port: 3773,
        }
    }

    #[test]
    fn the_proxy_sits_beside_tern() {
        assert_eq!(
            binary_beside(Path::new("/Applications/tern.app/Contents/MacOS/tern")),
            Some(PathBuf::from(
                "/Applications/tern.app/Contents/MacOS/tern-server"
            ))
        );
    }

    #[test]
    fn the_proxy_listens_on_a_free_loopback_port_and_stops_with_tern() {
        let args = args("http://127.0.0.1:3773", Path::new("/Users/me/.t3"));
        assert_eq!(
            args,
            [
                "--listen",
                "127.0.0.1:0",
                "--upstream",
                "http://127.0.0.1:3773",
                "--base-dir",
                "/Users/me/.t3",
                "--exit-with-stdin",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn tern_dials_the_port_the_proxy_took() {
        assert_eq!(
            parse_listening("tern-server listening on http://127.0.0.1:54321\n"),
            Some("ws://127.0.0.1:54321".into())
        );
        assert_eq!(
            parse_listening("tern-server listening on http://[::1]:54321"),
            Some("ws://[::1]:54321".into())
        );
        // Not loopback, not a port, or another line.
        assert_eq!(
            parse_listening("tern-server listening on http://192.168.0.2:54321"),
            None
        );
        assert_eq!(
            parse_listening("tern-server listening on http://127.0.0.1:0"),
            None
        );
        assert_eq!(parse_listening("forwarding"), None);
    }

    #[test]
    fn the_home_servers_port_comes_from_its_runtime_file_first() {
        assert_eq!(home_port(Some(3880), Some(3774)), 3880);
        assert_eq!(home_port(None, Some(3774)), 3774);
        assert_eq!(home_port(None, None), DEFAULT_PORT);
    }

    #[test]
    fn only_the_server_on_the_t3_home_goes_through_the_proxy() {
        let front = |upstream: &str| Plan::Front {
            upstream: upstream.into(),
        };
        assert_eq!(
            plan(&situation("ws://127.0.0.1:3773")),
            front("http://127.0.0.1:3773")
        );
        assert_eq!(
            plan(&situation("ws://localhost:3773/")),
            front("http://localhost:3773")
        );
        // Another port on this Mac, another machine, or TLS.
        assert_eq!(plan(&situation("ws://127.0.0.1:3774")), Plan::Direct);
        assert_eq!(plan(&situation("ws://192.168.0.2:3773")), Plan::Direct);
        assert_eq!(plan(&situation("wss://127.0.0.1:3773")), Plan::Direct);
        assert_eq!(plan(&situation("not a url")), Plan::Direct);
    }

    #[test]
    fn the_setting_and_the_development_override_keep_it_direct() {
        let off = Situation {
            enabled: false,
            ..situation("ws://127.0.0.1:3773")
        };
        assert_eq!(plan(&off), Plan::Direct);
        let overridden = Situation {
            overridden: true,
            ..situation("ws://127.0.0.1:3773")
        };
        assert_eq!(plan(&overridden), Plan::Direct);
    }

    #[test]
    fn falling_back_is_said_once() {
        let mut fronts = Fronts::default();
        assert_eq!(
            fronts.after(Happened::Ready("ws://127.0.0.1:54321".into())),
            (Some("ws://127.0.0.1:54321".into()), None)
        );
        assert_eq!(
            fronts.after(Happened::Exited("signal: 9".into())),
            (None, Some(Fallback::Stopped))
        );
        assert_eq!(
            fronts.after(Happened::Failed("missing".into())),
            (None, None)
        );
        // Turned off by the user is no fallback.
        let mut fronts = Fronts::default();
        assert_eq!(fronts.after(Happened::Stopped), (None, None));
        assert_eq!(
            fronts.after(Happened::Failed("missing".into())),
            (None, Some(Fallback::NotStarted("missing".into())))
        );
    }

    /// A stand-in for the proxy: prints where it listens, then runs until
    /// its standard input closes, as `--exit-with-stdin` does.
    fn stand_in(name: &str, script: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("tern-front-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join(BINARY);
        std::fs::write(&binary, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        (binary, dir.join("tern-server.log"))
    }

    #[test]
    fn a_started_proxy_is_dialed_and_stops_with_tern() {
        let (binary, log) = stand_in(
            "runs",
            "echo 'tern-server listening on http://127.0.0.1:54321'; cat > /dev/null",
        );
        let (exits, exited) = mpsc::channel();
        let (front, origin) = Front::start(
            &binary,
            "http://127.0.0.1:3773",
            Path::new("/t3"),
            &log,
            move |status| {
                let _ = exits.send(status);
            },
        )
        .unwrap();
        assert_eq!(origin, "ws://127.0.0.1:54321");
        front.stop();
        // Stopped by tern, so not reported.
        assert!(exited.recv_timeout(Duration::from_millis(200)).is_err());
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }

    #[test]
    fn a_proxy_that_exits_on_its_own_is_reported() {
        let (binary, log) = stand_in(
            "exits",
            "echo 'tern-server listening on http://127.0.0.1:54321'; exit 3",
        );
        let (exits, exited) = mpsc::channel();
        let (_front, _) = Front::start(
            &binary,
            "http://127.0.0.1:3773",
            Path::new("/t3"),
            &log,
            move |status| {
                let _ = exits.send(status);
            },
        )
        .unwrap();
        let status = exited.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(status.contains('3'), "{status}");
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }

    #[test]
    fn a_proxy_that_never_listens_fails_to_start() {
        let (binary, log) = stand_in("fails", "echo 'cannot listen' >&2; exit 1");
        let started = Front::start(
            &binary,
            "http://127.0.0.1:3773",
            Path::new("/t3"),
            &log,
            |_| {},
        );
        assert!(started.is_err());
        let missing = Front::start(
            &binary.with_file_name("none"),
            "http://127.0.0.1:3773",
            Path::new("/t3"),
            &log,
            |_| {},
        );
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }
}
