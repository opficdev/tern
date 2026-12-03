//! The servers feature's logic: the servers tern follows, pairing with one,
//! the server on this Mac and the `t3` CLI that runs it, `tern-server` in
//! front of it, a server's folders, the project changes the UI sends, and
//! the servers and tokens kept between launches. It knows nothing about the UI, so it runs in tests without GPUI.

pub mod cli;
pub mod folders;
pub mod front;
pub mod local_server;
pub mod node;
pub mod pairing;
pub mod project;
pub mod saved;
pub mod servers;
#[cfg(feature = "testing")]
pub mod testing;
