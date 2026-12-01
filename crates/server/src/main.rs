//! `tern-server --listen 127.0.0.1:3780 --upstream http://127.0.0.1:3773`

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use tern_server::proxy::{self, Upstream};
use tern_server::reads::Reads;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

const USAGE: &str =
    "usage: tern-server [--listen <address:port>] --upstream <http://host:port> [--base-dir <dir>]

  --listen    where to accept clients (default 127.0.0.1:3780)
  --upstream  the upstream server to forward to
  --base-dir  the upstream server's base folder (default $T3CODE_HOME, else ~/.t3)

Set RUST_LOG=tern_server=debug to log each RPC and how long it took.";

struct Args {
    listen: String,
    upstream: String,
    base_dir: Option<PathBuf>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut listen = "127.0.0.1:3780".to_owned();
    let mut upstream = None;
    let mut base_dir = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => listen = args.next().ok_or("--listen needs a value")?,
            "--upstream" => upstream = Some(args.next().ok_or("--upstream needs a value")?),
            "--base-dir" => {
                base_dir = Some(PathBuf::from(
                    args.next().ok_or("--base-dir needs a value")?,
                ));
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Args {
        listen,
        upstream: upstream.ok_or("--upstream is required")?,
        base_dir: base_dir.or_else(default_base_dir),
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
        tracing::info!(listen = %args.listen, upstream = %args.upstream, "forwarding");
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
