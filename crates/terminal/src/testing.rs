//! Fakes of a terminal the server runs, for tests and examples that run
//! without a server. Behind the `testing` feature.

use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::{SessionSnapshot, SessionStatus};

/// A running shell's first snapshot, with a prompt, a colored listing and
/// a command's output in its history.
pub fn snapshot(thread: ThreadId, terminal: &str) -> SessionSnapshot {
    let history = [
        "\x1b[1;32mtern\x1b[0m:\x1b[1;34m~/project\x1b[0m$ ls\r\n",
        "\x1b[1;34mcrates\x1b[0m  \x1b[1;34mdocs\x1b[0m  Cargo.lock  Cargo.toml  \x1b[1;32mscript.sh\x1b[0m\r\n",
        "\x1b[1;32mtern\x1b[0m:\x1b[1;34m~/project\x1b[0m$ cargo test\r\n",
        "\x1b[32mtest result: ok.\x1b[0m 12 passed; \x1b[31m0 failed\x1b[0m\r\n",
        "\x1b[1;32mtern\x1b[0m:\x1b[1;34m~/project\x1b[0m$ ",
    ]
    .concat();
    SessionSnapshot {
        thread_id: thread,
        terminal_id: terminal.to_owned(),
        cwd: "/tmp/project".to_owned(),
        worktree_path: None,
        status: SessionStatus::Running,
        pid: None,
        history,
        exit_code: None,
        label: String::new(),
        cols: None,
        rows: None,
        error: None,
    }
}
