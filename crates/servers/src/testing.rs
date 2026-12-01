//! Fakes for the servers views' tests and examples.

use std::path::PathBuf;

use crate::cli::Look;
use crate::local_server::Found;

/// What tern finds on a Mac whose server runs: a CLI and a server on a
/// scratch T3 home. Neither is there, so pairing with it fails.
pub fn local_look() -> Look {
    Look {
        t3_home: Some(PathBuf::from("/var/empty/t3-home")),
        cli: Some(PathBuf::from("/var/empty/t3")),
        found: Some(Found {
            http_origin: "http://127.0.0.1:3999".into(),
            port: 3999,
            label: "Mac".into(),
        }),
        default_address: None,
    }
}
