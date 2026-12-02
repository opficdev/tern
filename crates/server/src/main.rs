//! `tern-server --listen 127.0.0.1:3780 --upstream http://127.0.0.1:3773`

use std::io::{IsTerminal, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use tern_server::proxy::{self, Upstream};
use tern_server::reads::Reads;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

const USAGE: &str =
    "usage: tern-server [--listen <address:port>] --upstream <http://host:port> [--base-dir <dir>]
                   [--exit-with-stdin]

  --listen           where to accept clients (default 127.0.0.1:3780; port 0 picks a free one)
  --upstream         the upstream server to forward to
  --base-dir         the upstream server's base folder (default $T3CODE_HOME, else ~/.t3)
  --exit-with-stdin  stop when standard input closes, as when the app that started it quits

Once it listens, it prints `tern-server listening on http://<address:port>` to standard output.

Set RUST_LOG=tern_server=debug to log each RPC and how long it took.";

struct Args {
    listen: String,
    upstream: String,
    base_dir: Option<PathBuf>,
    exit_with_stdin: bool,
}

/// The line printed once the listener is bound, which tern waits for.
const LISTENING: &str = "tern-server listening on http://";

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut listen = "127.0.0.1:3780".to_owned();
    let mut upstream = None;
    let mut base_dir = None;
    let mut exit_with_stdin = false;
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
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Args {
        listen,
        upstream: upstream.ok_or("--upstream is required")?,
        base_dir: base_dir.or_else(default_base_dir),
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

/// Stops the process once standard input closes. The app that started it
/// holds the other end, so the proxy goes with it even when it crashes.
fn exit_when_stdin_closes() {
    std::thread::spawn(|| {
        let mut buffer = [0; 64];
        let mut stdin = std::io::stdin();
        while matches!(stdin.read(&mut buffer), Ok(read) if read > 0) {}
        tracing::info!("standard input closed; stopping");
        std::process::exit(0);
    });
}

fn main() -> ExitCode {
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
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("tern_server=info")),
        )
        .init();
    let upstream = match Upstream::new(&args.upstream) {
        Ok(upstream) => upstream,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the Tokio runtime starts");
    runtime.block_on(async {
        let listener = match TcpListener::bind(&args.listen).await {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("cannot listen on {}: {error}", args.listen);
                return ExitCode::FAILURE;
            }
        };
        let listen = listener
            .local_addr()
            .map_or_else(|_| args.listen.clone(), |address| address.to_string());
        tracing::info!(%listen, upstream = %args.upstream, "forwarding");
        // The app that started it reads where it listens from here.
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "{LISTENING}{listen}");
        let _ = stdout.flush();
        if args.exit_with_stdin {
            exit_when_stdin_closes();
        }
        let reads = Reads::new(args.base_dir, upstream.port());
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
    })
}
