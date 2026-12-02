//! What the servers views ask of the window that holds them. The app's
//! workspace implements [`Host`]: it keeps the connect form's state and the
//! servers it follows.

use gpui_kit::{Context, SharedString};
use tern_connections::servers::ServerKey;
use tern_core::Endpoint;

use crate::connect::ConnectForm;
use crate::local::LocalState;

pub trait Host: Sized + 'static {
    /// The connect form's fields and what pairing from it is doing.
    fn connect_form(&self) -> &ConnectForm;
    fn connect_form_mut(&mut self) -> &mut ConnectForm;
    /// What tern knows of this Mac's server.
    fn local(&self) -> &LocalState;
    fn local_mut(&mut self) -> &mut LocalState;
    /// Whether tern follows any server.
    fn following_any(&self) -> bool;
    /// Whether tern follows the server at `key`.
    fn follows(&self, key: &ServerKey) -> bool;
    /// Shows `notice` above the window's content.
    fn show_notice(&mut self, notice: SharedString);
    /// Connects to `endpoint` and shows it.
    fn connect(&mut self, endpoint: Endpoint, cx: &mut Context<Self>);
    /// Follows `endpoint` beside the server on screen.
    fn follow(&mut self, endpoint: Endpoint, cx: &mut Context<Self>);
    /// Stops following the server at `key`.
    fn drop_server(&mut self, key: &ServerKey, cx: &mut Context<Self>);
}
