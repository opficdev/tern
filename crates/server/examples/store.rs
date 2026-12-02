//! Follows an upstream server's database and prints what the read-only store
//! sees: whether it reads the file, and each commit with the newest event.
//!
//! `cargo run -p tern-server --example store -- <base-dir> <port>`
//!
//! Point it at a scratch base folder, never at `~/.t3`.

use std::path::PathBuf;
use std::time::Instant;

use tern_server::store::{Status, Store, Timing};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(base_dir), Some(port)) = (args.next(), args.next()) else {
        eprintln!("usage: store <base-dir> <port>");
        std::process::exit(2);
    };
    let port: u16 = port.parse().expect("the port is a number");
    let store = Store::follow(Some(PathBuf::from(base_dir)), port, Timing::default());
    let mut changes = store.changes();
    let started = Instant::now();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("the runtime starts");
    runtime.block_on(async {
        loop {
            let status = changes.borrow_and_update().clone();
            let newest = match status {
                Status::Open { .. } => store
                    .read(|snapshot| {
                        snapshot.query_row(
                            "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events",
                            [],
                            |row| row.get::<_, i64>(0),
                        )
                    })
                    .map_or_else(
                        |error| format!("{error:?}"),
                        |sequence| sequence.to_string(),
                    ),
                _ => "-".to_owned(),
            };
            println!(
                "{:>9.3}s {status:?} newest event {newest}",
                started.elapsed().as_secs_f64()
            );
            if changes.changed().await.is_err() {
                return;
            }
        }
    });
}
