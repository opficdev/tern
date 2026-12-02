//! Shadow reads: methods Rust answers from upstream's database through the
//! read-only store, while upstream keeps every write
//! (`docs/server-orchestration.md`, phase 1).
//!
//! A shadow read answers only when it can answer exactly as upstream would
//! at that moment, and forwards otherwise:
//!
//! - The store must read: upstream runs on the forwarded port, and its file
//!   matches the baseline (`store`).
//! - The socket must have no forwarded request upstream has not begun to
//!   answer, which `rpc` checks before it routes here. A write the client
//!   saw acknowledged is committed, and every read transaction starts at the
//!   newest commit, so the read sees it. A write still in flight may commit
//!   before upstream would have run the read, so the read goes after it.
//! - The method must not write itself, and its row must be one Rust encodes
//!   exactly (`turn_item`).

pub mod enrich;
pub mod identity;
pub mod schema;
pub mod search;
pub mod shell;
pub mod turn_item;

use serde_json::Value;
use serde_json::value::RawValue;

use self::enrich::{Available, Enrichment};
use crate::store::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shadow {
    /// `orchestration.getTurnItem`.
    TurnItem,
    /// `orchestration.getArchivedShellSnapshot`.
    ArchivedShell,
    /// `orchestration.searchThreads`.
    SearchThreads,
}

/// What shadow reads read from.
#[derive(Clone, Copy, Default)]
pub struct Sources<'a> {
    pub store: Option<&'a Store>,
    pub enrichment: Option<&'a Enrichment>,
}

/// Why a shadow read went upstream, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forward {
    /// A payload upstream would refuse, so it words the refusal.
    Payload,
    /// The store does not read now, or the read failed.
    Store,
    /// Upstream would write first, such as importing a V1 transcript.
    Writes,
    /// A row Rust does not encode exactly.
    Row,
    /// A repository identity upstream's source control providers could refine.
    Enrichment,
}

/// Answers `shadow` from the store. It blocks, so call it off the async
/// threads.
pub fn answer(
    shadow: Shadow,
    payload: Option<&RawValue>,
    sources: Sources<'_>,
) -> Result<Value, Forward> {
    let payload: Value = payload
        .and_then(|payload| serde_json::from_str(payload.get()).ok())
        .ok_or(Forward::Payload)?;
    let store = sources.store.ok_or(Forward::Store);
    match shadow {
        Shadow::TurnItem => {
            let input = turn_item::Input::read(&payload).ok_or(Forward::Payload)?;
            let row = store?
                .read(|snapshot| turn_item::read(snapshot, &input))
                .map_err(|_| Forward::Store)?;
            match row {
                turn_item::Row::ImportPending => Err(Forward::Writes),
                row => turn_item::answer(&row).ok_or(Forward::Row),
            }
        }
        Shadow::ArchivedShell => {
            // `Schema.Struct({})` takes any object.
            if !payload.is_object() {
                return Err(Forward::Payload);
            }
            let enrichment = sources.enrichment.ok_or(Forward::Store)?;
            let archived = store?
                .read(shell::archived)
                .map_err(|_| Forward::Store)?
                .map_err(|why| {
                    tracing::debug!(?why, "archived shell row not ported");
                    Forward::Row
                })?;
            let identities = identities(enrichment, &archived.projects)?;
            Ok(shell::archived_answer(&archived, &identities))
        }
        Shadow::SearchThreads => {
            let input = search::Input::read(&payload).ok_or(Forward::Payload)?;
            let now = jiff::Timestamp::now().as_millisecond() as f64;
            search::answer(sources.store, &input, now).map_err(|refusal| match refusal {
                search::Refusal::Payload => Forward::Payload,
                search::Refusal::Store => Forward::Store,
                search::Refusal::Row => Forward::Row,
            })
        }
    }
}

/// Each project's repository identity as `enrichProjectShells` adds it.
fn identities(
    enrichment: &Enrichment,
    projects: &[shell::project::Project],
) -> Result<Vec<Value>, Forward> {
    // Every root is asked for, as upstream asks, before any answer decides the read.
    let available: Vec<Available> = projects
        .iter()
        .map(|project| enrichment.get_available(&project.workspace_root))
        .collect();
    available
        .into_iter()
        .map(|available| match available {
            Available::Known { identity, .. } => Ok(identity),
            Available::Unsure => Err(Forward::Enrichment),
        })
        .collect()
}
