//! `tern-server --listen 127.0.0.1:3780 --upstream http://127.0.0.1:3773`, or
//! `tern-server --own <scratch dir>` with no upstream behind it.

use std::io::{ErrorKind, IsTerminal, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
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
       tern-server [--listen <address:port>] --own <dir> [--exit-with-stdin]

  --listen           where to accept clients (default 127.0.0.1:3780; port 0 picks a free one)
  --upstream         the upstream server to forward to
  --base-dir         the upstream server's base folder (default $T3CODE_HOME, else ~/.t3)
  --exit-with-stdin  stop when standard input closes or the app that started it exits
  --own              serve this base folder without an upstream server, for development on
                     scratch folders only; prints the token clients must present to stderr

Once it listens, it prints `tern-server listening on http://<address:port>` to standard output.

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
    Own(PathBuf),
}

/// The line printed once the listener is bound, which tern waits for.
const LISTENING: &str = "tern-server listening on http://";

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut listen = "127.0.0.1:3780".to_owned();
    let mut upstream = None;
    let mut base_dir = None;
    let mut exit_with_stdin = false;
    let mut own = None;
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
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let mode = match (own, upstream) {
        (Some(_), Some(_)) => return Err("--own and --upstream exclude each other".into()),
        (Some(_), None) if base_dir.is_some() => {
            return Err("--own names the base folder; leave out --base-dir".into());
        }
        (Some(dir), None) => Mode::Own(dir),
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
        std::process::exit(0);
    });
    let parent = std::os::unix::process::parent_id();
    std::thread::spawn(move || {
        while std::os::unix::process::parent_id() == parent {
            std::thread::sleep(PARENT_CHECK);
        }
        tracing::info!("the app that started it exited; stopping");
        std::process::exit(0);
    });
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
        Mode::Own(dir) => runtime.block_on(run_own(&args.listen, dir, args.exit_with_stdin)),
    };
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    code
}

/// Binds `listen`, then prints where it listens for the app that started it.
async fn bind(listen: &str, exit_with_stdin: bool) -> Option<(TcpListener, String)> {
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
    let Some((listener, listen)) = bind(listen, exit_with_stdin).await else {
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

async fn run_own(listen: &str, dir: PathBuf, exit_with_stdin: bool) -> ExitCode {
    let token = match own::new_token() {
        Ok(token) => token,
        Err(error) => {
            eprintln!("cannot make a token: {error}");
            return ExitCode::FAILURE;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| dir.clone());
    let own = match own::Own::open(&dir, cwd, token.clone()) {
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
    let Some((listener, listen)) = bind(listen, exit_with_stdin).await else {
        return ExitCode::FAILURE;
    };
    tracing::info!(%listen, base_dir = %dir.display(), "serving the base folder itself");
    own.import_legacy_transcripts_later();
    // Printed to the terminal only, never logged or written to disk.
    eprintln!("TERN_SERVER=ws://{listen} TERN_TOKEN={token}");
    tokio::select! {
        result = own::serve(listener, own) => {
            if let Err(error) = result {
                eprintln!("stopped accepting connections: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
    }
}
