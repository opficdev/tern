//! Forwarded requests that may write, until upstream begins to answer them.
//!
//! A shadow read answers from upstream's database. It must never answer from
//! a state older than a write the same client already saw acknowledged.
//! Upstream commits a write before it answers it, and every read
//! transaction starts at the newest commit, so an acknowledged write is
//! always seen. A write still in flight is not: Rust would read at once,
//! while upstream gets the read after the write on the same socket. So while
//! a socket has a request in flight that may write, its shadow reads go
//! upstream too, in order behind the write.
//!
//! A request is in flight from the moment the proxy forwards it until
//! upstream sends its first `Chunk` or its `Exit`: a unary method writes
//! before it answers, and a stream before its first item. Subscriptions are
//! never counted, since they stay open for the socket's life and a client
//! does not wait on them to see its own writes.

use std::collections::HashSet;
use std::sync::Mutex;

use crate::envelope::RequestKey;
use crate::routes;

#[derive(Default)]
pub struct Pending(Mutex<HashSet<RequestKey>>);

impl Pending {
    /// Notes a forwarded request when its method may write.
    pub fn forwarded(&self, id: &RequestKey, method: &str) {
        if may_write(method) {
            self.lock().insert(id.clone());
        }
    }

    /// Upstream sent the request's first `Chunk` or its `Exit`.
    pub fn answered(&self, id: &RequestKey) {
        self.lock().remove(id);
    }

    /// Whether a request that may write is in flight.
    pub fn any(&self) -> bool {
        !self.lock().is_empty()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashSet<RequestKey>> {
        self.0.lock().expect("the pending lock is not poisoned")
    }
}

/// Whether a forwarded method may write. Rust answers only reads, and a
/// subscription's name says so; anything else may write.
pub fn may_write(method: &str) -> bool {
    let name = method.rsplit('.').next().unwrap_or(method);
    routes::rust_method(method).is_none() && !name.starts_with("subscribe")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str) -> RequestKey {
        RequestKey(format!("\"{id}\""))
    }

    #[test]
    fn commands_and_unknown_methods_may_write_and_reads_and_subscriptions_do_not() {
        for writes in [
            "orchestration.dispatchCommand",
            "projects.writeFile",
            "git.runStackedAction",
            "no.such.method",
        ] {
            assert!(may_write(writes), "{writes}");
        }
        for reads in [
            "orchestration.subscribeShell",
            "orchestration.subscribeThread",
            "subscribeServerConfig",
            "subscribeVcsStatus",
            "orchestration.getTurnItem",
            "projects.searchEntries",
            "server.probe",
        ] {
            assert!(!may_write(reads), "{reads}");
        }
    }

    #[test]
    fn a_write_is_in_flight_until_upstream_first_answers_it() {
        let pending = Pending::default();
        pending.forwarded(&key("1"), "orchestration.subscribeShell");
        assert!(!pending.any());
        pending.forwarded(&key("2"), "orchestration.dispatchCommand");
        pending.forwarded(&key("3"), "orchestration.dispatchCommand");
        assert!(pending.any());
        pending.answered(&key("2"));
        assert!(pending.any());
        pending.answered(&key("3"));
        pending.answered(&key("9"));
        assert!(!pending.any());
    }
}
