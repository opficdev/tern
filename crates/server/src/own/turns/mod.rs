//! Turns in own mode (`docs/server-orchestration.md`, "Turns in own mode"). So far: the ids a
//! turn's events and records take (`ids`), the defaults decoding adds to what a turn writes
//! (`schemas`), and storing a thread's domain events as upstream's event sink does (`write`).

pub mod ids;
pub mod schemas;
pub mod write;
