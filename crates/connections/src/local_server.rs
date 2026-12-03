//! A T3 server on this Mac: finding the one that runs, pairing with it
//! through the `t3` CLI, and starting one when none runs.
//!
//! tern finds the running server the way `t3 pair` does
//! (`discoverPairTarget` in `upstream/apps/server/src/cli/pair.ts`). While a
//! server runs it keeps `server-runtime.json` in its state folder under the
//! T3 home, and it answers `/.well-known/t3/environment`. The T3 Code desktop
//! app runs the same server on the same T3 home, so tern finds that one too.
//!
//! To pair, tern runs `t3 auth pairing create --json`, which mints a one-time
//! code in that T3 home, and trades the code for a session as the connect
//! form does. The code reaches tern through a pipe and is spent at once.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::pairing;

/// The folder under the T3 home where a server keeps its state. A dev
/// server keeps its own in `dev`, which tern leaves alone.
const STATE_DIR: &str = "userdata";
/// Where a running server says where it listens.
const RUNTIME_FILE: &str = "server-runtime.json";
/// Where a server keeps the id it answers with.
const ENVIRONMENT_ID_FILE: &str = "environment-id";
/// Where a server describes itself, without a session.
pub const DESCRIPTOR_PATH: &str = "/.well-known/t3/environment";
/// The port a server takes when it is free.
pub const DEFAULT_PORT: u16 = 3773;
/// The name the server lists tern's session under, as the connect form
/// pairs.
pub const CLIENT_LABEL: &str = "tern";
/// How long a server may take to describe itself.
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
/// How long the one-time code lives. tern spends it within seconds.
const CODE_TTL: &str = "2m";

/// Where `t3 install` and package managers put the CLI, for a Mac where it
/// is not on `PATH`, as when tern starts from Finder.
const KNOWN_BINARIES: [&str; 2] = ["/opt/homebrew/bin/t3", "/usr/local/bin/t3"];

/// The T3 home: the folder `T3CODE_HOME` names, as upstream reads it, or
/// else `~/.t3`.
pub fn t3_home(t3code_home: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    let Some(dir) = t3code_home.map(str::trim).filter(|dir| !dir.is_empty()) else {
        return Some(home?.join(".t3"));
    };
    if dir == "~" {
        return home.map(Path::to_path_buf);
    }
    match dir.strip_prefix("~/") {
        Some(rest) => Some(home?.join(rest)),
        None => Some(PathBuf::from(dir)),
    }
}

fn runtime_file(t3_home: &Path) -> PathBuf {
    t3_home.join(STATE_DIR).join(RUNTIME_FILE)
}

fn environment_id_file(t3_home: &Path) -> PathBuf {
    t3_home.join(STATE_DIR).join(ENVIRONMENT_ID_FILE)
}

/// What a running server writes about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runtime {
    pub pid: u32,
    pub port: u16,
    /// Such as `http://127.0.0.1:3773`.
    pub origin: String,
}

/// Reads `server-runtime.json`. A version tern does not know reads as none.
pub fn parse_runtime(text: &str) -> Option<Runtime> {
    #[derive(Deserialize)]
    struct Record {
        version: u32,
        pid: u32,
        port: u16,
        origin: String,
    }
    let record: Record = serde_json::from_str(text.trim()).ok()?;
    (record.version == 1).then(|| Runtime {
        pid: record.pid,
        port: record.port,
        origin: record.origin.trim_end_matches('/').to_owned(),
    })
}

/// What a server says about itself at [`DESCRIPTOR_PATH`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub environment_id: String,
    /// The machine's name, such as the Mac's.
    pub label: String,
    pub server_version: String,
}

pub fn parse_descriptor(text: &str) -> Option<Descriptor> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Body {
        environment_id: String,
        label: String,
        server_version: String,
    }
    let body: Body = serde_json::from_str(text.trim()).ok()?;
    Some(Descriptor {
        environment_id: body.environment_id,
        label: body.label,
        server_version: body.server_version,
    })
}

/// Whether `origin` is a server on this Mac, the only kind tern pairs with
/// on its own.
pub fn is_loopback(origin: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Domain(domain)) => domain == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Whether the server that answered is the one that keeps its state in
/// the T3 home, whose `environment-id` file holds `kept_id`. A record a
/// killed server left behind can name a port another server took since,
/// and a code minted in this T3 home means nothing to that one.
pub fn is_same_server(descriptor: &Descriptor, kept_id: &str) -> bool {
    let kept_id = kept_id.trim();
    !kept_id.is_empty() && descriptor.environment_id == kept_id
}

/// A server running on this Mac that tern can pair with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Such as `http://127.0.0.1:3773`.
    pub http_origin: String,
    pub port: u16,
    /// The machine's name.
    pub label: String,
}

impl Found {
    /// The origin tern keeps the server under, as pairing gives it.
    pub fn ws_origin(&self) -> String {
        pairing::ws_origin(&self.http_origin)
    }
}

/// The server running on the T3 home `t3_home`, if one runs. Blocks on the
/// network for a moment, so call it off the UI thread.
pub fn find(t3_home: &Path) -> Option<Found> {
    let runtime = parse_runtime(&std::fs::read_to_string(runtime_file(t3_home)).ok()?)?;
    if !is_loopback(&runtime.origin) {
        return None;
    }
    let descriptor = describe(&runtime.origin)?;
    let kept_id = std::fs::read_to_string(environment_id_file(t3_home)).ok()?;
    is_same_server(&descriptor, &kept_id).then_some(Found {
        http_origin: runtime.origin,
        port: runtime.port,
        label: descriptor.label,
    })
}

/// Asks the server at `http_origin` to describe itself.
pub fn describe(http_origin: &str) -> Option<Descriptor> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(PROBE_TIMEOUT))
        .build()
        .into();
    let mut response = agent
        .get(&format!("{http_origin}{DESCRIPTOR_PATH}"))
        .call()
        .ok()?;
    parse_descriptor(&response.body_mut().read_to_string().ok()?)
}

/// The address of a server answering on `port`, the default port but in
/// tests, for the connect form to offer when no record names one. tern
/// does not know its T3 home, so the user pairs with it.
pub fn probe_port(port: u16) -> Option<String> {
    let address = format!("127.0.0.1:{port}");
    describe(&format!("http://{address}")).map(|_| address)
}

/// The places to look for the `t3` CLI, in the order to try them: the path
/// the user chose, then each folder on `PATH`, then the launcher the T3
/// Code desktop app keeps in the T3 home, then where `t3 install` and
/// package managers put it. A place named twice is tried once.
pub fn cli_candidates(
    chosen: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
    t3_home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut add = |candidate: PathBuf| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    if let Some(chosen) = chosen.map(str::trim).filter(|chosen| !chosen.is_empty()) {
        match (chosen.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => add(home.join(rest)),
            _ => add(PathBuf::from(chosen)),
        }
    }
    for folder in path.unwrap_or_default().split(':') {
        // An empty entry means the working folder, which is no place to
        // look for a tool.
        if folder.starts_with('/') {
            add(Path::new(folder).join("t3"));
        }
    }
    if let Some(t3_home) = t3_home {
        add(t3_home.join("bin/t3"));
    }
    if let Some(home) = home {
        add(home.join(".local/bin/t3"));
    }
    for known in KNOWN_BINARIES {
        add(PathBuf::from(known));
    }
    candidates
}

/// The version `t3 --version` prints, such as `0.1.13` from `t3 v0.1.13`.
pub fn parse_version(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let version = line.strip_prefix("t3 ")?.trim();
    let version = version.strip_prefix('v').unwrap_or(version);
    version
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| version.to_owned())
}

/// The arguments that mint a one-time pairing code in `t3_home`, printed
/// as JSON.
pub fn pairing_args(t3_home: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["auth", "pairing", "create", "--base-dir"]
        .map(OsString::from)
        .into();
    args.push(t3_home.into());
    args.extend(["--json", "--label", CLIENT_LABEL, "--ttl", CODE_TTL].map(OsString::from));
    args
}

/// The arguments that run a server on `t3_home` that opens no browser, on
/// `port`, or without one on a port the server picks.
pub fn serve_args(t3_home: &Path, port: Option<u16>) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["serve", "--no-browser", "--base-dir"]
        .map(OsString::from)
        .into();
    args.push(t3_home.into());
    if let Some(port) = port {
        args.extend(["--port".into(), port.to_string().into()]);
    }
    args
}

/// The port to start a server on: the one tern's server took before, so
/// the saved server is still at its address, else the default port, as
/// long as `is_free` says it is. `None` lets the server pick one.
pub fn serve_port(remembered: Option<u16>, is_free: impl Fn(u16) -> bool) -> Option<u16> {
    let port = remembered.unwrap_or(DEFAULT_PORT);
    is_free(port).then_some(port)
}

/// The one-time code `t3 auth pairing create --json` prints.
pub fn parse_pairing_code(text: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Issued {
        credential: String,
    }
    let issued: Issued = serde_json::from_str(text.trim()).ok()?;
    let code = issued.credential.trim();
    (!code.is_empty()).then(|| code.to_owned())
}

/// What stands in the server's log for a pairing code.
pub const HIDDEN: &str = "[hidden by tern]";

/// A line of the server's output as tern logs it. `t3 serve` prints a
/// pairing code when it is ready, as text, in links and as a QR code, so
/// the code is hidden and the QR code dropped.
pub fn redact(line: &str) -> Option<String> {
    if is_qr_row(line) {
        return None;
    }
    let indent = &line[..line.len() - line.trim_start().len()];
    if line.trim_start().starts_with("Token:") {
        return Some(format!("{indent}Token: {HIDDEN}"));
    }
    let mut redacted = line.to_owned();
    for key in ["token=", "token%3D", "token%3d"] {
        redacted = hide_after(&redacted, key);
    }
    Some(redacted)
}

/// A row of a QR code drawn with half blocks.
fn is_qr_row(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && line.chars().all(|c| matches!(c, ' ' | '█' | '▀' | '▄'))
}

/// `text` with the value after each `key` hidden, up to the next `&`, quote
/// or space.
fn hide_after(text: &str, key: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(key) {
        let (before, after) = rest.split_at(at + key.len());
        out.push_str(before);
        let end = after
            .find(|c: char| c == '&' || c == '\'' || c == '"' || c.is_whitespace())
            .unwrap_or(after.len());
        if end > 0 {
            out.push_str(HIDDEN);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// How long a server that ran this long counts as having run well, so its
/// next crash starts the count again.
const STABLE_RUN: Duration = Duration::from_secs(60);
/// How many crashes in a row tern restarts the server after.
const MAX_RESTARTS: u32 = 5;
/// The wait before the first restart. Each next one waits twice as long.
const FIRST_RESTART_DELAY: Duration = Duration::from_secs(1);

/// When to start a server tern runs again after it exits on its own.
#[derive(Debug, Default)]
pub struct Restarts {
    /// Exits in a row, each soon after its start.
    crashes: u32,
}

impl Restarts {
    /// The wait before starting the server again after it exited, having run
    /// for `ran_for`, or `None` once it keeps crashing.
    pub fn after_exit(&mut self, ran_for: Duration) -> Option<Duration> {
        if ran_for >= STABLE_RUN {
            self.crashes = 0;
        }
        self.crashes += 1;
        (self.crashes <= MAX_RESTARTS).then(|| FIRST_RESTART_DELAY * (1 << (self.crashes - 1)))
    }
}

/// What tern knows of this Mac's server when it decides what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Local {
    /// A server runs on the T3 home.
    Running {
        /// tern follows it already, as a saved server.
        followed: bool,
        /// The user removed it from tern, so tern leaves it be.
        dismissed: bool,
    },
    /// None runs.
    Stopped,
}

/// What tern decides from on launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Situation {
    /// "Connect to a local server automatically".
    pub auto_connect: bool,
    /// "Start a local server when none is running": `None` until the user
    /// answered the question.
    pub auto_start: Option<bool>,
    /// tern follows some server already, this Mac's or another.
    pub following_any: bool,
    pub local: Local,
    /// A server answers on the default port that tern cannot pair with on
    /// its own, as one on another T3 home.
    pub elsewhere: bool,
    /// The `t3` CLI was found.
    pub cli: bool,
    /// tern runs its own server in place of this Mac's, on a copy of its data.
    pub own_server: bool,
}

/// What tern does on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Nothing.
    Stay,
    /// Pair with the running server and connect.
    Pair,
    /// Start a server, then pair with it.
    Start,
    /// Ask whether to start a server, and remember the answer.
    Ask,
}

/// Decides what tern does on its own about this Mac's server.
pub fn plan(situation: &Situation) -> Plan {
    if !situation.auto_connect || !situation.cli {
        return Plan::Stay;
    }
    match situation.local {
        Local::Running {
            followed: false,
            dismissed: false,
        } => Plan::Pair,
        Local::Running { .. } => Plan::Stay,
        // tern's own server takes the place of the one it would start.
        Local::Stopped if situation.own_server && situation.following_any => Plan::Stay,
        Local::Stopped => match situation.auto_start {
            Some(true) => Plan::Start,
            Some(false) => Plan::Stay,
            // Only where the connect form would show, so a user who works
            // with another server is not asked.
            None if situation.following_any || situation.elsewhere => Plan::Stay,
            None => Plan::Ask,
        },
    }
}

/// What the connect form offers about this Mac's server, beside pairing by
/// hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// Nothing more.
    Nothing,
    /// Say the CLI is missing and let the user point at it.
    ChooseCli,
    /// Connect to the server that runs.
    Pair,
    /// Start one.
    Start,
}

pub fn offer(cli: bool, local: Local) -> Offer {
    match (cli, local) {
        (false, _) => Offer::ChooseCli,
        (true, Local::Stopped) => Offer::Start,
        (
            true,
            Local::Running {
                followed: false, ..
            },
        ) => Offer::Pair,
        (true, Local::Running { followed: true, .. }) => Offer::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNTIME: &str = include_str!("../tests/fixtures/t3-cli/server-runtime.json");
    const DESCRIPTOR: &str = include_str!("../tests/fixtures/t3-cli/well-known-environment.json");
    const VERSION: &str = include_str!("../tests/fixtures/t3-cli/version.txt");
    const PAIRING: &str = include_str!("../tests/fixtures/t3-cli/auth-pairing-create.json");
    const SERVE: &str = include_str!("../tests/fixtures/t3-cli/serve-stdout.txt");

    #[test]
    fn the_t3_home_follows_t3code_home_else_dot_t3() {
        let home = Path::new("/Users/me");
        assert_eq!(
            t3_home(None, Some(home)),
            Some(PathBuf::from("/Users/me/.t3"))
        );
        assert_eq!(
            t3_home(Some("  "), Some(home)),
            Some(PathBuf::from("/Users/me/.t3"))
        );
        assert_eq!(
            t3_home(Some("/tmp/scratch"), Some(home)),
            Some(PathBuf::from("/tmp/scratch"))
        );
        assert_eq!(
            t3_home(Some("~/work/t3"), Some(home)),
            Some(PathBuf::from("/Users/me/work/t3"))
        );
        assert_eq!(t3_home(Some("~"), Some(home)), Some(home.to_path_buf()));
        assert_eq!(t3_home(None, None), None);
    }

    #[test]
    fn reads_where_a_running_server_listens() {
        assert_eq!(
            parse_runtime(RUNTIME),
            Some(Runtime {
                pid: 88077,
                port: 3880,
                origin: "http://127.0.0.1:3880".into(),
            })
        );
        // A later format is not guessed at.
        let later = RUNTIME.replace(r#""version":1"#, r#""version":2"#);
        assert_eq!(parse_runtime(&later), None);
        assert_eq!(parse_runtime(""), None);
    }

    #[test]
    fn only_the_server_that_keeps_its_state_here_is_paired_with() {
        let descriptor = parse_descriptor(DESCRIPTOR).unwrap();
        assert_eq!(descriptor.label, "Scratch Mac");
        assert_eq!(descriptor.server_version, "0.1.13");
        assert!(is_same_server(
            &descriptor,
            "0aa3cd1e-d650-4a9a-acac-43e50103d3b0\n"
        ));
        assert!(!is_same_server(&descriptor, "another-environment"));
        assert!(!is_same_server(&descriptor, ""));
    }

    #[test]
    fn only_a_server_on_this_mac_is_paired_with_on_its_own() {
        assert!(is_loopback("http://127.0.0.1:3773"));
        assert!(is_loopback("http://localhost:3773"));
        assert!(is_loopback("http://[::1]:3773"));
        assert!(!is_loopback("http://192.168.0.2:3773"));
        assert!(!is_loopback("https://box.example"));
        assert!(!is_loopback("not a url"));
    }

    #[test]
    fn the_cli_is_looked_for_where_the_user_and_installers_put_it() {
        let home = Path::new("/Users/me");
        let t3 = Path::new("/Users/me/.t3");
        let candidates = cli_candidates(
            Some("~/bin/t3"),
            Some("/usr/bin::relative:/Users/me/.local/bin"),
            Some(home),
            Some(t3),
        );
        assert_eq!(
            candidates,
            [
                "/Users/me/bin/t3",
                "/usr/bin/t3",
                "/Users/me/.local/bin/t3",
                "/Users/me/.t3/bin/t3",
                "/opt/homebrew/bin/t3",
                "/usr/local/bin/t3",
            ]
            .map(PathBuf::from)
        );
        // Without a choice or PATH, as when started from Finder.
        assert_eq!(
            cli_candidates(Some(" "), None, Some(home), Some(t3))[0],
            PathBuf::from("/Users/me/.t3/bin/t3")
        );
    }

    #[test]
    fn reads_the_cli_version() {
        assert_eq!(parse_version(VERSION).as_deref(), Some("0.1.13"));
        assert_eq!(parse_version("\nt3 0.2.0\n").as_deref(), Some("0.2.0"));
        assert_eq!(parse_version("node: command not found"), None);
        assert_eq!(parse_version("t3 vnext"), None);
    }

    #[test]
    fn reads_the_one_time_code() {
        assert_eq!(parse_pairing_code(PAIRING).as_deref(), Some("EWFTQ3P7U4CN"));
        assert_eq!(parse_pairing_code(r#"{"credential":" "}"#), None);
        assert_eq!(parse_pairing_code("No running T3 Code server found."), None);
    }

    #[test]
    fn the_cli_runs_on_the_t3_home_tern_found() {
        let home = Path::new("/tmp/scratch home");
        assert_eq!(
            pairing_args(home),
            [
                "auth",
                "pairing",
                "create",
                "--base-dir",
                "/tmp/scratch home",
                "--json",
                "--label",
                "tern",
                "--ttl",
                "2m",
            ]
            .map(OsString::from)
        );
        assert_eq!(
            serve_args(home, None),
            ["serve", "--no-browser", "--base-dir", "/tmp/scratch home"].map(OsString::from)
        );
        assert_eq!(
            serve_args(home, Some(3774)),
            [
                "serve",
                "--no-browser",
                "--base-dir",
                "/tmp/scratch home",
                "--port",
                "3774"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn a_started_server_keeps_its_address_while_it_can() {
        let all_free = |_| true;
        assert_eq!(serve_port(None, all_free), Some(DEFAULT_PORT));
        assert_eq!(serve_port(Some(59527), all_free), Some(59527));
        // Taken by something else: the server picks another.
        assert_eq!(serve_port(Some(59527), |port| port != 59527), None);
        assert_eq!(serve_port(None, |port| port != DEFAULT_PORT), None);
    }

    #[test]
    fn the_log_keeps_no_pairing_code() {
        let logged: Vec<String> = SERVE.lines().filter_map(redact).collect();
        let text = logged.join("\n");
        assert!(!text.contains("HR7NTVAR7Z33"), "{text}");
        assert!(!text.contains('█'));
        assert!(text.contains("Listening on http://127.0.0.1:3880"));
        assert!(text.contains("Connection string: http://127.0.0.1:3880"));
        assert!(text.contains(&format!("Token: {HIDDEN}")));
        assert!(text.contains(&format!("/pair#token={HIDDEN}")));
        assert!(text.contains(&format!("pair%23token%3D{HIDDEN}")));
        // Other lines stay as they are.
        assert_eq!(redact("  plain line").as_deref(), Some("  plain line"));
        assert_eq!(redact("").as_deref(), Some(""));
        assert_eq!(
            redact("a?token=X&b=1 token=Y").as_deref(),
            Some(format!("a?token={HIDDEN}&b=1 token={HIDDEN}").as_str())
        );
    }

    #[test]
    fn a_crashing_server_is_restarted_less_often_then_left() {
        let mut restarts = Restarts::default();
        let quick = Duration::from_secs(2);
        let waits: Vec<_> = (0..6).map(|_| restarts.after_exit(quick)).collect();
        assert_eq!(
            waits,
            [
                Some(Duration::from_secs(1)),
                Some(Duration::from_secs(2)),
                Some(Duration::from_secs(4)),
                Some(Duration::from_secs(8)),
                Some(Duration::from_secs(16)),
                None,
            ]
        );
    }

    #[test]
    fn a_server_that_ran_well_starts_the_count_again() {
        let mut restarts = Restarts::default();
        for _ in 0..4 {
            restarts.after_exit(Duration::from_secs(1));
        }
        assert_eq!(
            restarts.after_exit(Duration::from_secs(600)),
            Some(Duration::from_secs(1))
        );
    }

    fn situation(local: Local) -> Situation {
        Situation {
            auto_connect: true,
            auto_start: None,
            following_any: false,
            local,
            elsewhere: false,
            cli: true,
            own_server: false,
        }
    }

    const RUNNING: Local = Local::Running {
        followed: false,
        dismissed: false,
    };
    const FOLLOWED: Local = Local::Running {
        followed: true,
        dismissed: false,
    };
    const DISMISSED: Local = Local::Running {
        followed: false,
        dismissed: true,
    };

    #[test]
    fn a_running_server_is_paired_with_beside_saved_ones() {
        assert_eq!(plan(&situation(RUNNING)), Plan::Pair);
        let beside = Situation {
            following_any: true,
            ..situation(RUNNING)
        };
        assert_eq!(plan(&beside), Plan::Pair);
    }

    #[test]
    fn a_followed_or_removed_server_is_left_be() {
        assert_eq!(plan(&situation(FOLLOWED)), Plan::Stay);
        assert_eq!(plan(&situation(DISMISSED)), Plan::Stay);
    }

    #[test]
    fn nothing_happens_on_its_own_with_the_setting_off() {
        for local in [RUNNING, Local::Stopped] {
            let off = Situation {
                auto_connect: false,
                auto_start: Some(true),
                ..situation(local)
            };
            assert_eq!(plan(&off), Plan::Stay);
        }
    }

    #[test]
    fn nothing_happens_on_its_own_without_the_cli() {
        for local in [RUNNING, Local::Stopped] {
            for auto_start in [None, Some(true)] {
                let missing = Situation {
                    cli: false,
                    auto_start,
                    ..situation(local)
                };
                assert_eq!(plan(&missing), Plan::Stay);
            }
        }
    }

    #[test]
    fn with_none_running_tern_starts_one_asks_or_waits() {
        let stopped = situation(Local::Stopped);
        assert_eq!(plan(&stopped), Plan::Ask);
        let on = Situation {
            auto_start: Some(true),
            ..stopped
        };
        assert_eq!(plan(&on), Plan::Start);
        let off = Situation {
            auto_start: Some(false),
            ..stopped
        };
        assert_eq!(plan(&off), Plan::Stay);
        // Starting beside another server is up to the setting.
        let beside = Situation {
            following_any: true,
            ..on
        };
        assert_eq!(plan(&beside), Plan::Start);
    }

    #[test]
    fn tern_s_own_server_takes_the_place_of_one_it_would_start() {
        let owned = Situation {
            following_any: true,
            auto_start: Some(true),
            own_server: true,
            ..situation(Local::Stopped)
        };
        assert_eq!(plan(&owned), Plan::Stay);
        // With no server to take the place of, tern still pairs with one first.
        let first = Situation {
            following_any: false,
            ..owned
        };
        assert_eq!(plan(&first), Plan::Start);
        assert_eq!(
            plan(&Situation {
                own_server: true,
                ..situation(RUNNING)
            }),
            Plan::Pair
        );
    }

    #[test]
    fn a_user_with_another_server_is_not_asked() {
        let beside = Situation {
            following_any: true,
            ..situation(Local::Stopped)
        };
        assert_eq!(plan(&beside), Plan::Stay);
        // Nor one who runs a server tern cannot pair with on its own.
        let elsewhere = Situation {
            elsewhere: true,
            ..situation(Local::Stopped)
        };
        assert_eq!(plan(&elsewhere), Plan::Stay);
        // Starting one is still up to the setting.
        let on = Situation {
            auto_start: Some(true),
            ..elsewhere
        };
        assert_eq!(plan(&on), Plan::Start);
    }

    #[test]
    fn the_connect_form_offers_what_can_be_done() {
        assert_eq!(offer(false, RUNNING), Offer::ChooseCli);
        assert_eq!(offer(false, Local::Stopped), Offer::ChooseCli);
        assert_eq!(offer(true, Local::Stopped), Offer::Start);
        assert_eq!(offer(true, RUNNING), Offer::Pair);
        // One the user removed can still be connected to by hand.
        assert_eq!(offer(true, DISMISSED), Offer::Pair);
        assert_eq!(offer(true, FOLLOWED), Offer::Nothing);
    }
}
