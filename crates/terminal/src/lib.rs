//! Terminals, GPUI-free unless the `view` feature is on: the thread's
//! interactive shells at the crate root, and `command_output`, which draws
//! the command output that `tern_core::terminal` keeps.
//!
//! The crate root is the thread's interactive shells, which the server runs in the thread's
//! folder, as upstream's thread terminal drawer has them.
//!
//! The server owns each PTY and keeps it running while no client follows
//! it, so a terminal works the same on a remote server and comes back after
//! a reconnect from the history the server replays. This module keeps what
//! the client decides: which terminals a thread has, what keys send, how
//! many cells fit, how output is batched, and the emulated screen.

pub mod batch;
#[cfg(feature = "view")]
pub mod command_output;
pub mod emulator;
pub mod grid;
pub mod keys;
pub mod sessions;

pub use emulator::{Cursor, CursorShape, Emulator, Frame, Palette, SelectionKind, Span};
pub use grid::GridSize;
pub use sessions::{Label, Sessions, Tab, Toggled};
