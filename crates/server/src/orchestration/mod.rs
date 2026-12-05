//! The orchestration reads ported from upstream, which own mode serves over its database
//! (`own::shell` and the modules that borrow from here): the shell stream and its thread and
//! project rows (`shell`), thread search (`search`), turn items (`turn_item`), repository
//! identities and the project enrichment that keeps them (`identity`, `enrich`), and the parts
//! of Effect Schema and JavaScript's string rules they write with (`schema`).
//!
//! Each read answers only where it answers exactly as upstream would, and says why it cannot
//! otherwise, so own mode refuses with upstream's error for the method and a cause that names
//! what is not ported.

pub mod enrich;
pub mod identity;
pub use tern_server_wire::schema;
pub mod search;
pub mod shell;
pub mod turn_item;
