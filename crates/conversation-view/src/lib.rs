//! The conversation's views that stand apart from the thread view: the
//! images it shows and their menu, the image viewer, code blocks, and the
//! file panel. The thread view itself, with its rows, approvals and
//! questions, stays in the app, where it meets the composer (see
//! `docs/crates.md`).

pub mod code_block;
pub mod file_panel;
pub mod images;
pub mod viewer;
