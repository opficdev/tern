//! `tern-server --listen 127.0.0.1:3780 --upstream http://127.0.0.1:3773`, or
//! `tern-server --own <scratch dir>` with no upstream behind it, or
//! `tern-server auth pairing create --base-dir <dir>` to mint a pairing code for it.

use std::io::{ErrorKind, IsTerminal, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use nix::sys::signal::SigSet;
use tern_server::own;
use tern_server::proxy::{self, Upstream};
use tern_server::reads::Reads;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

const USAGE: &str =
    "usage: tern-server [--listen <address:port>] --upstream <http://host:port> [--base-dir <dir>]
                   [--exit-with-stdin]
       tern-server [--listen <address:port>] --own <dir> [--copy-from <dir>] [--exit-with-stdin]
                   [--no-dev-session] [--app-session]
       tern-server auth pairing create --base-dir <dir> [--json] [--label <label>] [--ttl <ttl>]
                   [--scope <scope>]... [--base-url <url>]

  --listen           where to accept clients (default 127.0.0.1:3780; port 0 picks a free one)
  --upstream         the upstream server to forward to
  --base-dir         the upstream server's base folder (default $T3CODE_HOME, else ~/.t3)
  --exit-with-stdin  stop when standard input closes or the app that started it exits
  --own              serve this base folder without an upstream server; prints a session token
                     for development to stderr
  --copy-from        in own mode, a T3 home whose data the base folder takes a copy of the
                     first time, when it holds no database yet (default: none)
  --no-dev-session   in own mode, issue no session at start; clients pair with a code
  --app-session      in own mode, issue tern's app a session at start, revoking the one an
                     earlier start issued, and print `tern-server session <token>` to standard
                     output before the listening line

`auth pairing create` mints a one-time pairing code in the base folder, as `t3 auth pairing
create` does, whether or not own mode serves it. The code is valid for 5 minutes unless --ttl
says otherwise (such as 2m, 1h or 30d).

Once it listens, it prints `tern-server listening on http://<address:port>` to standard output.

In own mode, TERN_NODE names the Node that runs the provider bridge. The bridge is the packed one
in TERN_BRIDGE, else the one beside tern-server in tern.app, else, with TERN_UPSTREAM_DIR (an
installed upstream checkout), the bridge's source in this repository.

Set RUST_LOG=tern_server=debug to log each RPC and how long it took.";

struct Args {
    listen: String,
    mode: Mode,
    exit_with_stdin: bool,
}

enum Mode {
    Proxy {
        upstream: String,
        base_dir: Option<PathBuf>,
    },
    Own {
        dir: PathBuf,
        copy_from: Option<PathBuf>,
        dev_session: bool,
        app_session: bool,
    },
    Pairing(Pairing),
}

/// `auth pairing create`.
struct Pairing {
    base_dir: PathBuf,
    json: bool,
    label: Option<String>,
    ttl_ms: i64,
    scopes: Vec<String>,
    base_url: Option<url::Url>,
}

/// Reads a duration such as `5m`, `1h`, `30d` or `15 minutes`, in milliseconds.
fn parse_ttl(text: &str) -> Option<i64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let unit_ms = match unit.trim().to_ascii_lowercase().as_str() {
        "ms" | "millis" | "millisecond" | "milliseconds" => 1.0,
        "s" | "sec" | "secs" | "second" | "seconds" => 1e3,
        "m" | "min" | "mins" | "minute" | "minutes" => 6e4,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3.6e6,
        "d" | "day" | "days" => 8.64e7,
        "w" | "week" | "weeks" => 6.048e8,
        _ => return None,
    };
    let ms = (number * unit_ms).round();
    (ms > 0.0 && ms < 8.64e15).then_some(ms as i64)
}

fn parse_pairing(mut args: impl Iterator<Item = String>) -> Result<Pairing, String> {
    let mut base_dir = None;
    let mut json = false;
    let mut label = None;
    let mut ttl_ms = own::access::pairing::DEFAULT_TTL_MS;
    let mut scopes: Vec<String> = Vec::new();
    let mut base_url = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--base-dir" => {
                base_dir = Some(PathBuf::from(
                    args.next().ok_or("--base-dir needs a value")?,
                ));
            }
            "--json" => json = true,
            "--label" => label = Some(args.next().ok_or("--label needs a value")?),
            "--ttl" => {
                let text = args.next().ok_or("--ttl needs a value")?;
                ttl_ms = parse_ttl(&text).ok_or(format!("--ttl cannot read {text}"))?;
            }
            "--scope" => {
                let scope = args.next().ok_or("--scope needs a value")?;
                if !own::access::GRANT_SCOPES.contains(&scope.as_str()) {
                    return Err(format!("unknown scope {scope}"));
                }
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            "--base-url" => {
                let text = args.next().ok_or("--base-url needs a value")?;
                let url = url::Url::parse(&text)
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .ok_or(format!(
                        "--base-url needs an http:// or https:// URL, not {text}"
                    ))?;
                base_url = Some(url);
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if scopes.is_empty() {
        scopes = own::access::STANDARD_SCOPES
            .iter()
            .map(|&scope| scope.to_owned())
            .collect();
    }
    Ok(Pairing {
        base_dir: base_dir
            .or_else(default_base_dir)
            .ok_or("--base-dir is required")?,
        json,
        label: label
            .map(|label| label.trim().to_owned())
            .filter(|label| !label.is_empty()),
        ttl_ms,
        scopes,
        base_url,
    })
}

/// The line printed once the listener is bound, which tern waits for.
const LISTENING: &str = "tern-server listening on http://";

fn parse(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut args = args.peekable();
    if args.peek().map(String::as_str) == Some("auth") {
        args.next();
        if args.next().as_deref() != Some("pairing") || args.next().as_deref() != Some("create") {
            return Err("the auth command is `auth pairing create`".into());
        }
        return Ok(Args {
            listen: String::new(),
            mode: Mode::Pairing(parse_pairing(args)?),
            exit_with_stdin: false,
        });
    }
    let mut listen = "127.0.0.1:3780".to_owned();
    let mut upstream = None;
    let mut base_dir = None;
    let mut exit_with_stdin = false;
    let mut own = None;
    let mut dev_session = true;
    let mut copy_from = None;
    let mut app_session = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = args.next().ok_or("--listen needs a value")?,
            "--upstream" => upstream = Some(args.next().ok_or("--upstream needs a value")?),
            "--base-dir" => {
                base_dir = Some(PathBuf::from(
                    args.next().ok_or("--base-dir needs a value")?,
                ));
            }
            "--exit-with-stdin" => exit_with_stdin = true,
            "--own" => own = Some(PathBuf::from(args.next().ok_or("--own needs a value")?)),
            "--no-dev-session" => dev_session = false,
            "--app-session" => app_session = true,
            "--copy-from" => {
                copy_from = Some(PathBuf::from(
                    args.next().ok_or("--copy-from needs a value")?,
                ));
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let mode = match (own, upstream) {
        (Some(_), Some(_)) => return Err("--own and --upstream exclude each other".into()),
        (Some(_), None) if base_dir.is_some() => {
            return Err("--own names the base folder; leave out --base-dir".into());
        }
        (Some(dir), None) => Mode::Own {
            dir,
            copy_from,
            dev_session,
            app_session,
        },
        (None, _) if copy_from.is_some() || app_session => {
            return Err("--copy-from and --app-session need --own".into());
        }
        (None, upstream) => Mode::Proxy {
            upstream: upstream.ok_or("--upstream is required")?,
            base_dir: base_dir.or_else(default_base_dir),
        },
    };
    Ok(Args {
        listen,
        mode,
        exit_with_stdin,
    })
}

/// The base folder the `t3` CLI picks: `T3CODE_HOME`, else `~/.t3`.
fn default_base_dir() -> Option<PathBuf> {
    let home = std::env::home_dir();
    let chosen = std::env::var("T3CODE_HOME").ok();
    match chosen
        .as_deref()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        None => Some(home?.join(".t3")),
        Some("~") => home,
        Some(dir) => match dir.strip_prefix("~/") {
            Some(rest) => Some(home?.join(rest)),
            None => Some(PathBuf::from(dir)),
        },
    }
}

/// How often the proxy checks that the app that started it still runs.
const PARENT_CHECK: Duration = Duration::from_millis(500);
/// How long tasks have to end once the proxy stops on Ctrl-C.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// Stops the process once the app that started it goes. The app holds the
/// other end of standard input, so it closes when the app quits or crashes;
/// in case something else keeps the pipe open, it also stops once its parent
/// is no longer the app.
fn exit_with_parent() {
    std::thread::spawn(|| {
        let mut buffer = [0; 64];
        let mut stdin = std::io::stdin();
        loop {
            match stdin.read(&mut buffer) {
                Ok(read) if read > 0 => {}
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                _ => break,
            }
        }
        tracing::info!("standard input closed; stopping");
        stop();
    });
    let parent = std::os::unix::process::parent_id();
    std::thread::spawn(move || {
        while std::os::unix::process::parent_id() == parent {
            std::thread::sleep(PARENT_CHECK);
        }
        tracing::info!("the app that started it exited; stopping");
        stop();
    });
}

/// The runtime file own mode wrote, which it removes when it stops.
static RUNTIME_FILE: OnceLock<PathBuf> = OnceLock::new();

fn clear_runtime_file() {
    if let Some(state_dir) = RUNTIME_FILE.get() {
        own::runtime::clear(state_dir, std::process::id());
    }
}

/// Stops the process now, removing the runtime file first.
fn stop() -> ! {
    clear_runtime_file();
    std::process::exit(0);
}

fn main() -> ExitCode {
    // A parent may start it with signals blocked, as a GPUI background
    // thread has them, and every thread inherits the mask. SIGTERM would then
    // wait forever, and Ctrl-C and child exits would never arrive.
    let _ = SigSet::empty().thread_set_mask();
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            if !error.is_empty() {
                eprintln!("{error}\n");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        // Once the app that read standard error is gone, writing to it fails;
        // reporting that would panic the logging thread.
        .log_internal_errors(false)
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("tern_server=info")),
        )
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the Tokio runtime starts");
    let code = match args.mode {
        Mode::Proxy { upstream, base_dir } => runtime.block_on(run_proxy(
            &args.listen,
            &upstream,
            base_dir,
            args.exit_with_stdin,
        )),
        Mode::Own {
            dir,
            copy_from,
            dev_session,
            app_session,
        } => runtime.block_on(run_own(
            &args.listen,
            dir,
            copy_from,
            args.exit_with_stdin,
            Sessions {
                dev: dev_session,
                app: app_session,
            },
        )),
        Mode::Pairing(pairing) => create_pairing(&pairing),
    };
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    code
}

/// Binds `listen`, then prints where it listens for the app that started it, once `ready`
/// has run.
async fn bind<F: Future<Output = ()>>(
    listen: &str,
    exit_with_stdin: bool,
    ready: impl FnOnce(&TcpListener) -> F,
) -> Option<(TcpListener, String)> {
    let listener = match TcpListener::bind(listen).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("cannot listen on {listen}: {error}");
            return None;
        }
    };
    let address = listener
        .local_addr()
        .map_or_else(|_| listen.to_owned(), |address| address.to_string());
    ready(&listener).await;
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{LISTENING}{address}");
    let _ = stdout.flush();
    if exit_with_stdin {
        exit_with_parent();
    }
    Some((listener, address))
}

async fn run_proxy(
    listen: &str,
    upstream_origin: &str,
    base_dir: Option<PathBuf>,
    exit_with_stdin: bool,
) -> ExitCode {
    let upstream = match Upstream::new(upstream_origin) {
        Ok(upstream) => upstream,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let Some((listener, listen)) = bind(listen, exit_with_stdin, |_| async {}).await else {
        return ExitCode::FAILURE;
    };
    tracing::info!(%listen, upstream = upstream_origin, "forwarding");
    let reads = Reads::new(base_dir, upstream.port());
    tokio::select! {
        result = proxy::serve(listener, upstream, reads) => {
            if let Err(error) = result {
                eprintln!("stopped accepting connections: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
    }
}

/// `auth pairing create`: writes a pairing link to the base folder's database and prints its
/// code, as `t3 auth pairing create` does.
fn create_pairing(pairing: &Pairing) -> ExitCode {
    let state_dir = pairing.base_dir.join("userdata");
    let db = match own::db::Database::open(&state_dir) {
        Ok(db) => Arc::new(db),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let access = own::access::Access::new(db, &state_dir);
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let link = match access.create_link(
        &pairing.scopes,
        pairing.label.as_deref(),
        pairing.ttl_ms,
        now_ms,
    ) {
        Ok(link) => link,
        Err(error) => {
            eprintln!("cannot create a pairing link: {error:?}");
            return ExitCode::FAILURE;
        }
    };
    let pair_url = pairing.base_url.as_ref().and_then(|base| {
        let mut url = base.join("/pair").ok()?;
        url.set_fragment(Some(&format!("token={}", link.credential)));
        Some(url.to_string())
    });
    let expires_at = own::iso(link.expires_at_ms);
    if pairing.json {
        let mut output = serde_json::Map::new();
        output.insert("id".into(), link.id.into());
        output.insert("credential".into(), link.credential.into());
        if let Some(label) = link.label {
            output.insert("label".into(), label.into());
        }
        output.insert("scopes".into(), link.scopes.into());
        output.insert("expiresAt".into(), expires_at.into());
        if let Some(pair_url) = pair_url {
            output.insert("pairUrl".into(), pair_url.into());
        }
        let text = serde_json::to_string_pretty(&serde_json::Value::Object(output))
            .expect("the output serializes");
        println!("{text}");
    } else {
        println!("Issued client pairing token {}.", link.id);
        println!("Token: {}", link.credential);
        if let Some(pair_url) = pair_url {
            println!("Pair URL: {pair_url}");
        }
        println!("Expires at: {expires_at}");
    }
    ExitCode::SUCCESS
}

/// Ctrl-C and SIGTERM, caught from when it is made: a signal that comes before the server waits
/// for it still stops it cleanly, rather than with the default action.
struct ShutdownSignals {
    interrupt: Option<tokio::signal::unix::Signal>,
    terminate: Option<tokio::signal::unix::Signal>,
}

impl ShutdownSignals {
    fn catch() -> Self {
        use tokio::signal::unix::{SignalKind, signal};
        Self {
            interrupt: signal(SignalKind::interrupt()).ok(),
            terminate: signal(SignalKind::terminate()).ok(),
        }
    }

    /// Waits for Ctrl-C or SIGTERM.
    async fn wait(mut self) {
        async fn next(signal: Option<&mut tokio::signal::unix::Signal>) {
            match signal {
                Some(signal) => {
                    signal.recv().await;
                }
                None => std::future::pending().await,
            }
        }
        tokio::select! {
            () = next(self.interrupt.as_mut()) => {}
            () = next(self.terminate.as_mut()) => {}
        }
    }
}

/// The provider bridge own mode runs, from the environment: the packed bridge in `TERN_BRIDGE`,
/// else the one beside tern-server in `tern.app`, else the source with `TERN_UPSTREAM_DIR`. All
/// run with `TERN_NODE`.
fn bridge_command() -> Option<tern_server::bridge::Command> {
    let node = PathBuf::from(std::env::var_os("TERN_NODE")?);
    let packed = std::env::var_os("TERN_BRIDGE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| own::packed_bridge_beside(&exe))
        });
    if let Some(folder) = packed {
        return Some(own::packed_bridge(&node, &folder));
    }
    let upstream = std::env::var_os("TERN_UPSTREAM_DIR")?;
    Some(own::source_bridge(&node, upstream.as_ref()))
}

/// The exit code when the T3 home's database is off tern's baseline, so own mode cannot take
/// it; tern then runs the upstream server behind the proxy.
const EXIT_OFF_BASELINE: u8 = 3;

/// The sessions own mode issues at start.
struct Sessions {
    /// One for development, printed to standard error.
    dev: bool,
    /// tern's app's, printed to standard output for the app that started it.
    app: bool,
}

/// What own mode prints before tern's app session, which the app reads and never logs.
const APP_SESSION: &str = "tern-server session ";

async fn run_own(
    listen: &str,
    dir: PathBuf,
    copy_from: Option<PathBuf>,
    exit_with_stdin: bool,
    sessions: Sessions,
) -> ExitCode {
    // Caught before the listening line, which tells a parent it may stop the server.
    let signals = ShutdownSignals::catch();
    let bridge = bridge_command();
    if let Some(t3_home) = copy_from {
        let (home, base, check) = (t3_home.clone(), dir.clone(), bridge.clone());
        let copied = tokio::task::spawn_blocking(move || {
            own::copy::copy_home(&home, &base, |settings| match &check {
                Some(command) => own::check_settings(command, settings),
                None => own::copy::SettingsVerdict::Unchecked,
            })
        })
        .await;
        match copied {
            Ok(Ok(copied)) => {
                if let own::copy::Copied::Copied(settings) = copied {
                    tracing::info!(from = %t3_home.display(), ?settings, "took a copy of the T3 home");
                }
            }
            Ok(Err(own::copy::CopyError::Mismatch(mismatch))) => {
                eprintln!("cannot take a copy of {}: {mismatch}", t3_home.display());
                return ExitCode::from(EXIT_OFF_BASELINE);
            }
            Ok(Err(error)) => {
                eprintln!("cannot take a copy of {}: {error}", t3_home.display());
                return ExitCode::FAILURE;
            }
            Err(_) => return ExitCode::FAILURE,
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| dir.clone());
    let own = match own::Own::open(&dir, cwd) {
        Ok(own) => own,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let _watcher = match own.settings.watch() {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("cannot watch {}: {error}", own.settings.path().display());
            return ExitCode::FAILURE;
        }
    };
    if sessions.app {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match own.access.issue_app_session(now_ms) {
            Ok(issued) => {
                let mut stdout = std::io::stdout();
                let _ = writeln!(stdout, "{APP_SESSION}{}", issued.token);
                let _ = stdout.flush();
            }
            Err(error) => {
                eprintln!("cannot issue tern's session: {error:?}");
                return ExitCode::FAILURE;
            }
        }
    }
    // The runtime file is in place before the listening line, so whoever waits for the line
    // finds the file too.
    let ready = |listener: &TcpListener| {
        let address = listener.local_addr().ok();
        let (own, state_dir) = (own.clone(), dir.join("userdata"));
        async move {
            if let Some(address) = address {
                own.describe(address.port()).await;
                write_runtime_file(&state_dir, address);
            }
        }
    };
    let Some((listener, listen)) = bind(listen, exit_with_stdin, ready).await else {
        return ExitCode::FAILURE;
    };
    tracing::info!(%listen, base_dir = %dir.display(), "serving the base folder itself");
    // Turns, and everything else upstream's code runs, go through the provider bridge.
    if let Some(bridge) = bridge {
        own.attach_bridge(bridge);
    }
    own.recover(own::turns::recovery::Trigger::Startup).await;
    own.import_legacy_transcripts_later();
    own.maintain_database();
    own.settle_threads_automatically();
    own.run_scheduled_tasks();
    if sessions.dev {
        let now_ms = jiff::Timestamp::now().as_millisecond();
        match own.access.issue_cli_session("tern-server --own", now_ms) {
            // Printed to the terminal only, never logged or written to disk.
            Ok(issued) => eprintln!("TERN_SERVER=ws://{listen} TERN_TOKEN={}", issued.token),
            Err(error) => eprintln!("cannot issue a development session: {error:?}"),
        }
    }
    let serving = own.clone();
    let code = tokio::select! {
        result = own::serve(listener, serving) => {
            if let Err(error) = result {
                eprintln!("stopped accepting connections: {error}");
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        () = signals.wait() => ExitCode::SUCCESS,
    };
    own.recover(own::turns::recovery::Trigger::Shutdown).await;
    clear_runtime_file();
    code
}

/// Says where own mode listens, for the `t3` CLI and tern.
fn write_runtime_file(state_dir: &Path, address: std::net::SocketAddr) {
    let started_at = own::iso(jiff::Timestamp::now().as_millisecond());
    let state = own::runtime::state(address, std::process::id(), &started_at);
    match own::runtime::write(state_dir, &state) {
        Ok(()) => {
            let _ = RUNTIME_FILE.set(state_dir.to_owned());
        }
        Err(error) => tracing::warn!(%error, "could not write the runtime file"),
    }
}
