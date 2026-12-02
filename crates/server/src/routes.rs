//! Which RPC methods Rust answers. A method not in [`METHODS`] goes upstream.
//!
//! To move a method to Rust, add a row with its handler and the scope upstream
//! requires for it (`RPC_REQUIRED_SCOPES` in
//! `upstream/apps/server/src/auth/RpcAuthorization.ts`). To send it back
//! upstream, set its route to [`Route::Forward`].

use crate::local::Handler;
use crate::reads::Read;
use crate::shadow::Shadow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Forward,
    Rust(Handler),
}

#[derive(Debug)]
pub struct Method {
    /// The RPC tag, such as `server.probe`.
    pub tag: &'static str,
    pub route: Route,
    /// The scope a session needs to call it. Without it, or when the proxy
    /// cannot tell, the request goes upstream, which answers or refuses it.
    pub scope: &'static str,
}

const ORCHESTRATION_READ: &str = "orchestration:read";
const FILESYSTEM_READ: &str = "filesystem:read";

pub const METHODS: &[Method] = &[
    Method {
        tag: "server.probe",
        route: Route::Rust(Handler::ServerProbe),
        scope: ORCHESTRATION_READ,
    },
    Method {
        tag: "server.getHostResources",
        route: Route::Rust(Handler::Read(Read::HostResources)),
        scope: ORCHESTRATION_READ,
    },
    Method {
        tag: "filesystem.browse",
        route: Route::Rust(Handler::Read(Read::Browse)),
        scope: FILESYSTEM_READ,
    },
    Method {
        tag: "filesystem.getMetadata",
        route: Route::Rust(Handler::Read(Read::Metadata)),
        scope: FILESYSTEM_READ,
    },
    Method {
        tag: "projects.readFile",
        route: Route::Rust(Handler::Read(Read::ReadFile)),
        scope: FILESYSTEM_READ,
    },
    Method {
        tag: "projects.listEntries",
        route: Route::Rust(Handler::Read(Read::ListEntries)),
        scope: FILESYSTEM_READ,
    },
    Method {
        tag: "projects.listIgnoredFiles",
        route: Route::Rust(Handler::Read(Read::ListIgnoredFiles)),
        scope: FILESYSTEM_READ,
    },
    Method {
        tag: "projects.searchEntries",
        route: Route::Rust(Handler::Read(Read::SearchEntries)),
        scope: FILESYSTEM_READ,
    },
    Method {
        tag: "projects.searchContents",
        route: Route::Rust(Handler::Read(Read::SearchContents)),
        scope: FILESYSTEM_READ,
    },
    Method {
        tag: "vcs.listRefs",
        route: Route::Rust(Handler::Read(Read::ListRefs)),
        scope: ORCHESTRATION_READ,
    },
    Method {
        tag: "orchestration.getTurnItem",
        route: Route::Rust(Handler::Shadow(Shadow::TurnItem)),
        scope: ORCHESTRATION_READ,
    },
    Method {
        tag: "orchestration.getArchivedShellSnapshot",
        route: Route::Rust(Handler::Shadow(Shadow::ArchivedShell)),
        scope: ORCHESTRATION_READ,
    },
    Method {
        tag: "orchestration.subscribeShell",
        route: Route::Rust(Handler::ShellStream),
        scope: ORCHESTRATION_READ,
    },
    Method {
        tag: "orchestration.searchThreads",
        route: Route::Rust(Handler::Shadow(Shadow::SearchThreads)),
        scope: ORCHESTRATION_READ,
    },
];

/// The method and its handler when Rust answers `tag`.
pub fn rust_method(tag: &str) -> Option<(&'static Method, Handler)> {
    find(METHODS, tag)
}

fn find(table: &'static [Method], tag: &str) -> Option<(&'static Method, Handler)> {
    table
        .iter()
        .find(|method| method.tag == tag)
        .and_then(|method| match method.route {
            Route::Rust(handler) => Some((method, handler)),
            Route::Forward => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_the_stateless_reads_ref_listing_turn_items_the_shell_and_search_are_answered_in_rust()
     {
        for (tag, expected, scope) in [
            ("server.probe", Handler::ServerProbe, ORCHESTRATION_READ),
            (
                "server.getHostResources",
                Handler::Read(Read::HostResources),
                ORCHESTRATION_READ,
            ),
            (
                "filesystem.browse",
                Handler::Read(Read::Browse),
                FILESYSTEM_READ,
            ),
            (
                "filesystem.getMetadata",
                Handler::Read(Read::Metadata),
                FILESYSTEM_READ,
            ),
            (
                "projects.readFile",
                Handler::Read(Read::ReadFile),
                FILESYSTEM_READ,
            ),
            (
                "projects.listEntries",
                Handler::Read(Read::ListEntries),
                FILESYSTEM_READ,
            ),
            (
                "projects.listIgnoredFiles",
                Handler::Read(Read::ListIgnoredFiles),
                FILESYSTEM_READ,
            ),
            (
                "projects.searchEntries",
                Handler::Read(Read::SearchEntries),
                FILESYSTEM_READ,
            ),
            (
                "projects.searchContents",
                Handler::Read(Read::SearchContents),
                FILESYSTEM_READ,
            ),
            (
                "vcs.listRefs",
                Handler::Read(Read::ListRefs),
                ORCHESTRATION_READ,
            ),
            (
                "orchestration.getTurnItem",
                Handler::Shadow(Shadow::TurnItem),
                ORCHESTRATION_READ,
            ),
            (
                "orchestration.getArchivedShellSnapshot",
                Handler::Shadow(Shadow::ArchivedShell),
                ORCHESTRATION_READ,
            ),
            (
                "orchestration.subscribeShell",
                Handler::ShellStream,
                ORCHESTRATION_READ,
            ),
            (
                "orchestration.searchThreads",
                Handler::Shadow(Shadow::SearchThreads),
                ORCHESTRATION_READ,
            ),
        ] {
            let (method, handler) = rust_method(tag).unwrap();
            assert_eq!(handler, expected, "{tag}");
            assert_eq!(method.scope, scope, "{tag}");
        }
        for forwarded in [
            "server.getConfig",
            "orchestration.subscribeThread",
            "orchestration.dispatchCommand",
            "terminal.attach",
            "terminal.open",
            "subscribeVcsStatus",
            "vcs.refreshStatus",
            "review.getDiffPreview",
            "device.list",
            "projects.writeFile",
            "workspace.listFolders",
            "server.getProcessResourceHistory",
            "no.such.method",
            "",
        ] {
            assert!(rust_method(forwarded).is_none(), "{forwarded} is forwarded");
        }
    }

    #[test]
    fn a_forward_row_sends_its_method_upstream() {
        const FLIPPED: &[Method] = &[Method {
            tag: "server.probe",
            route: Route::Forward,
            scope: "orchestration:read",
        }];
        assert!(find(FLIPPED, "server.probe").is_none());
    }

    #[test]
    fn each_method_has_one_row() {
        for (index, method) in METHODS.iter().enumerate() {
            assert!(
                METHODS[index + 1..]
                    .iter()
                    .all(|other| other.tag != method.tag),
                "{} has more than one row",
                method.tag,
            );
        }
    }
}
