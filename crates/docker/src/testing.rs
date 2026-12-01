//! A fake of the docker CLI's runtime, for tests and examples that run
//! without Docker. Behind the `testing` feature.
//!
//! The containers were recorded with `docker inspect` from a scratch
//! compose project (`/scratch`) and two loose containers.

use std::path::PathBuf;

use tokio::sync::mpsc;

use crate::Container;
use crate::cli::{Docker, Event, Events, Status};

/// The recorded containers: a compose project's running one, and two loose
/// ones that exited.
pub fn containers() -> Vec<Container> {
    crate::parse_inspect(include_str!("fixtures/inspect.json"))
}

/// A runtime that has found a CLI and reports the recorded containers.
/// What it is asked to do reaches no CLI.
pub fn runtime() -> (Docker, Events) {
    let (events, receiver) = mpsc::unbounded_channel();
    // The receiver is still here, so neither send fails.
    let _ = events.send(Event::Status(Status::Ready(PathBuf::from(
        "/usr/local/bin/docker",
    ))));
    let _ = events.send(Event::Containers(containers()));
    (Docker::detached(), receiver)
}
