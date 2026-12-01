//! The commands and skills the `/` and `$` menu offers.

use std::rc::Rc;

use gpui_kit::App;
use tern_protocol::server::{ProviderSkill, ProviderSlashCommand};

/// The commands and skills of the provider the composer sends to, which the
/// workspace knows.
#[derive(Default)]
pub struct CommandCatalog {
    pub commands: Vec<ProviderSlashCommand>,
    pub skills: Vec<ProviderSkill>,
}

/// Reads the [`CommandCatalog`] for the thread or new thread on screen.
pub type CatalogSource = Rc<dyn Fn(&mut App) -> CommandCatalog>;
