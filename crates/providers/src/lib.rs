//! The providers feature's logic, GPUI-free. For now it holds what adding
//! an account to an agent decides and which Claude account tern switches
//! to; the rest of the feature moves here in stage 9 of `docs/crates.md`.

pub mod account_setup;
pub mod accounts;
pub mod claude_add;
pub mod claude_switch;
