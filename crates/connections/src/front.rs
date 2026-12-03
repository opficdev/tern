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
//! By default tern runs `tern-server` in own mode instead: it serves a copy
//! of the T3 home's data in tern's own folder, taken the first time, with the
//! provider bridge and no upstream server (`docs/server.md`). Until the proxy
//! mode is retired, a setting goes back to the proxy, and tern goes back to it
//! by itself when own mode cannot start.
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
/// What own mode prints before tern's session, which is never logged.
const SESSION: &str = "tern-server session ";
/// How long the proxy may take to listen. It binds in milliseconds.
const READY_TIMEOUT: Duration = Duration::from_secs(3);
/// How long own mode may take to listen: the first start copies the T3
/// home's database and attachments.
const OWN_READY_TIMEOUT: Duration = Duration::from_secs(300);
/// Own mode's exit code when the T3 home's database is off its baseline.
const EXIT_OFF_BASELINE: i32 = 3;
/// Why own mode did not start when the T3 home's database is off its baseline.
pub const OFF_BASELINE: &str = "the existing server's database is from another version";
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

/// The arguments that run own mode on tern's folder `base_dir`, taking a copy
/// of `t3_home` the first time, and printing tern's session. It stops when
/// tern closes its standard input.
pub fn own_args(base_dir: &Path, t3_home: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--listen", LISTEN, "--own"].map(OsString::from).into();
    args.push(base_dir.into());
    args.push("--copy-from".into());
    args.push(t3_home.into());
    args.extend(["--exit-with-stdin", "--no-dev-session", "--app-session"].map(OsString::from));
    args
}

/// tern's own folder own mode serves, beside its other files.
pub fn own_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/server"))
}

/// The packed provider bridge beside tern's executable `exe`, in
/// `tern.app/Contents/Resources/bridge`.
pub fn bridge_beside(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent()?.parent()?.join("Resources/bridge");
    folder.join("bin.mjs").is_file().then_some(folder)
}

/// The session own mode printed for tern, from one line of its output.
pub fn parse_session(line: &str) -> Option<String> {
    let token = line.trim().strip_prefix(SESSION)?.trim();
    (!token.is_empty()).then(|| token.to_owned())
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
    /// "Use tern's own server" in Settings: own mode instead of the proxy.
    pub own: bool,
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
    /// Start own mode and dial it with its session. When it cannot start,
    /// the proxy in front of `upstream` instead.
    Own { upstream: String },
}

/// Whether to connect to a server through the proxy or own mode. Only the
/// server on this Mac's T3 home goes through them, the one tern pairs with on
/// its own; a server elsewhere, or on this Mac on another port, goes
/// directly. Own mode serves a copy of that server's data, so it takes the
/// server's place even with the proxy turned off.
pub fn plan(situation: &Situation) -> Plan {
    if situation.overridden || (!situation.enabled && !situation.own) {
        return Plan::Direct;
    }
    let Ok(url) = url::Url::parse(situation.origin) else {
        return Plan::Direct;
    };
    let home = url.scheme() == "ws"
        && local_server::is_loopback(situation.origin)
        && url.port() == Some(situation.home_port);
    match (home, url.host_str()) {
        (true, Some(host)) => {
            let upstream = format!("http://{host}:{}", situation.home_port);
            if situation.own {
                Plan::Own { upstream }
            } else {
                Plan::Front { upstream }
            }
        }
        _ => Plan::Direct,
    }
}

/// What happened to the proxy in front of a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Happened {
    /// It listens at this WebSocket origin.
    Ready(String),
    /// Own mode listens at this WebSocket origin and gave this session.
    Owned(String, String),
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

/// Where the backend goes after what happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    /// Through the proxy at this origin, with the server's token.
    Proxy(String),
    /// To own mode at this origin, with its session.
    Own { origin: String, token: String },
}

/// Where the connection goes after what happened to the proxy, and when to
/// tell the user. tern says once per launch that it fell back, however
/// many times it does.
#[derive(Debug, Default)]
pub struct Fronts {
    said: bool,
}

impl Fronts {
    /// Where to dial, or `None` to dial the server directly, and the
    /// fallback to tell the user about, if any.
    pub fn after(&mut self, happened: Happened) -> (Option<Via>, Option<Fallback>) {
        let fallback = match happened {
            Happened::Ready(origin) => return (Some(Via::Proxy(origin)), None),
            Happened::Owned(origin, token) => return (Some(Via::Own { origin, token }), None),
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
        let launch = Launch {
            args: args(upstream, t3_home),
            env: Vec::new(),
            ready_timeout: READY_TIMEOUT,
        };
        Self::launch(binary, launch, log, on_exit).map(|(front, started)| (front, started.origin))
    }

    /// Starts own mode at `binary` on tern's folder `base_dir`, taking a copy
    /// of `t3_home` the first time, with the Node at `node` running the
    /// packed bridge in `bridge`. Returns it, the WebSocket origin to dial it
    /// at and tern's session. It fails with [`OFF_BASELINE`] when the T3
    /// home's database is off its baseline.
    pub fn start_own(
        binary: &Path,
        own: &Own,
        log: &Path,
        on_exit: impl FnOnce(String) + Send + 'static,
    ) -> Result<(Self, String, String), String> {
        let mut env = vec![(
            OsString::from("TERN_NODE"),
            own.node.clone().into_os_string(),
        )];
        if let Some(bridge) = &own.bridge {
            env.push(("TERN_BRIDGE".into(), bridge.clone().into_os_string()));
        }
        let launch = Launch {
            args: own_args(&own.base_dir, &own.t3_home),
            env,
            ready_timeout: OWN_READY_TIMEOUT,
        };
        let (front, started) = Self::launch(binary, launch, log, on_exit)?;
        let session = started
            .session
            .ok_or_else(|| "it gave no session".to_owned())?;
        Ok((front, started.origin, session))
    }

    fn launch(
        binary: &Path,
        launch: Launch,
        log: &Path,
        on_exit: impl FnOnce(String) + Send + 'static,
    ) -> Result<(Self, Started), String> {
        if !tern_core::cli::is_executable(binary) {
            return Err(format!("{} is missing", binary.display()));
        }
        let mut command = Command::new(binary);
        command
            .args(&launch.args)
            .envs(launch.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own group, so a Ctrl-C meant for tern in a terminal leaves
            // it to tern to stop.
            .process_group(0);
        let mut child = spawn(&mut command).map_err(|error| error.to_string())?;
        let log = open_log(log);
        copy_output(child.stderr.take(), log.clone());
        let (listening, ready) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut listening = Some(listening);
                let mut session = None;
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    // The session never reaches the log.
                    if let Some(token) = parse_session(&line) {
                        session = Some(token);
                        continue;
                    }
                    if let Some(origin) = parse_listening(&line)
                        && let Some(listening) = listening.take()
                    {
                        let _ = listening.send(Started {
                            origin,
                            session: session.take(),
                        });
                    }
                    write_log(&log, &line);
                }
            });
        }
        let started = match ready.recv_timeout(launch.ready_timeout) {
            Ok(started) => started,
            Err(error) => {
                let _ = child.kill();
                let status = child.wait();
                return Err(match (error, status) {
                    (mpsc::RecvTimeoutError::Timeout, _) => "it did not listen in time".into(),
                    (_, Ok(status)) if status.code() == Some(EXIT_OFF_BASELINE) => {
                        OFF_BASELINE.into()
                    }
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
        Ok((front, started))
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

/// What own mode needs to start.
#[derive(Debug, Clone)]
pub struct Own {
    /// tern's own folder ([`own_dir`]).
    pub base_dir: PathBuf,
    /// The T3 home to take a copy of the first time.
    pub t3_home: PathBuf,
    /// The Node that runs the provider bridge.
    pub node: PathBuf,
    /// The packed bridge ([`bridge_beside`]); `None` leaves it to
    /// `tern-server`, which in development runs the bridge's source when
    /// `TERN_UPSTREAM_DIR` is set.
    pub bridge: Option<PathBuf>,
}

/// How to run `tern-server`.
struct Launch {
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    ready_timeout: Duration,
}

/// What `tern-server` printed before it listened.
struct Started {
    origin: String,
    session: Option<String>,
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

/// Spawns `command`, again for a moment while its file is still open for
/// writing elsewhere (`ETXTBSY`), as when it was just replaced, or a process
/// forked meanwhile still holds it.
fn spawn(command: &mut Command) -> std::io::Result<std::process::Child> {
    /// `ETXTBSY`.
    const TEXT_FILE_BUSY: i32 = 26;
    let mut tries = 0;
    loop {
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(TEXT_FILE_BUSY) && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            spawned => return spawned,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn situation(origin: &str) -> Situation<'_> {
        Situation {
            enabled: true,
            own: false,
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
    fn own_mode_takes_the_home_servers_place_even_without_the_proxy() {
        let own = Situation {
            own: true,
            enabled: false,
            ..situation("ws://127.0.0.1:3773")
        };
        assert_eq!(
            plan(&own),
            Plan::Own {
                upstream: "http://127.0.0.1:3773".into()
            }
        );
        // Another server stays direct, and the development override wins.
        assert_eq!(
            plan(&Situation {
                origin: "ws://192.168.0.2:3773",
                ..own
            }),
            Plan::Direct
        );
        assert_eq!(
            plan(&Situation {
                overridden: true,
                ..own
            }),
            Plan::Direct
        );
    }

    #[test]
    fn own_mode_copies_the_t3_home_once_and_hands_tern_a_session() {
        let args = own_args(
            Path::new("/Users/me/Library/Application Support/tern/server"),
            Path::new("/Users/me/.t3"),
        );
        assert_eq!(
            args,
            [
                "--listen",
                "127.0.0.1:0",
                "--own",
                "/Users/me/Library/Application Support/tern/server",
                "--copy-from",
                "/Users/me/.t3",
                "--exit-with-stdin",
                "--no-dev-session",
                "--app-session",
            ]
            .map(OsString::from)
        );
        assert_eq!(
            parse_session("tern-server session abc.def\n"),
            Some("abc.def".into())
        );
        assert_eq!(parse_session("tern-server session "), None);
        assert_eq!(
            parse_session("tern-server listening on http://127.0.0.1:1"),
            None
        );
    }

    #[test]
    fn own_mode_is_dialed_with_its_session() {
        let mut fronts = Fronts::default();
        assert_eq!(
            fronts.after(Happened::Owned("ws://127.0.0.1:5".into(), "token".into())),
            (
                Some(Via::Own {
                    origin: "ws://127.0.0.1:5".into(),
                    token: "token".into()
                }),
                None
            )
        );
    }

    #[test]
    fn own_mode_prints_its_session_before_it_listens_and_the_log_never_holds_it() {
        let (binary, log) = stand_in(
            "own",
            "echo 'tern-server session secret.token'; \
             echo 'tern-server listening on http://127.0.0.1:54321'; cat > /dev/null",
        );
        let own = Own {
            base_dir: "/tern".into(),
            t3_home: "/t3".into(),
            node: "/node".into(),
            bridge: None,
        };
        let (front, origin, session) = Front::start_own(&binary, &own, &log, |_| {}).unwrap();
        assert_eq!(origin, "ws://127.0.0.1:54321");
        assert_eq!(session, "secret.token");
        front.stop();
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!logged.contains("secret.token"), "{logged}");
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }

    #[test]
    fn own_mode_off_the_baseline_says_so() {
        let (binary, log) = stand_in("off", "echo 'cannot take a copy' >&2; exit 3");
        let own = Own {
            base_dir: "/tern".into(),
            t3_home: "/t3".into(),
            node: "/node".into(),
            bridge: None,
        };
        let started = Front::start_own(&binary, &own, &log, |_| {});
        assert_eq!(started.err().as_deref(), Some(OFF_BASELINE));
        let _ = std::fs::remove_dir_all(binary.parent().unwrap());
    }

    #[test]
    fn falling_back_is_said_once() {
        let mut fronts = Fronts::default();
        assert_eq!(
            fronts.after(Happened::Ready("ws://127.0.0.1:54321".into())),
            (Some(Via::Proxy("ws://127.0.0.1:54321".into())), None)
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
