//! The forge a remote is on, as the source control registry's `recognizeRemote` names it
//! (`upstream/packages/source-control-core/src/shared/definition.ts` and each host's
//! `definition.ts`): its kind, its name and its base URL.

use serde_json::{Value, json};
use url::Url;

use tern_server_projection::identity::remote::{
    CURSOR_ORIGIN_WEB_BASE_URL, RemoteHost, parse_git_remote_host, recognize_remote,
};

/// `SourceControlProviderInfo` for a remote URL, or `None` for one that names no host. A host no
/// definition claims is `unknown`, named by its host, which upstream's CLIs may refine and own
/// mode does not ask yet.
pub fn recognize(remote_url: &str) -> Option<Value> {
    let kind = recognize_remote(remote_url)?;
    let RemoteHost { host, hostname } = parse_git_remote_host(remote_url)?;
    let (name, base_url) = match kind {
        "gitcafe" => ("GitCafe".to_owned(), format!("https://{hostname}")),
        "tanstack-source" => (
            "TanStack Source".to_owned(),
            "https://source.tanstack.com".to_owned(),
        ),
        "cursor-origin" => (
            "Cursor Origin".to_owned(),
            CURSOR_ORIGIN_WEB_BASE_URL.to_owned(),
        ),
        "forgejo" => {
            let is_http = remote_url
                .get(..5)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http:"))
                || remote_url
                    .get(..6)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https:"));
            let base_url = if is_http {
                Url::parse(remote_url).ok()?.origin().ascii_serialization()
            } else {
                format!("https://{host}")
            };
            ("Forgejo".to_owned(), base_url)
        }
        "github" => (
            if hostname == "github.com" {
                "GitHub"
            } else {
                "GitHub Self-Hosted"
            }
            .to_owned(),
            format!("https://{host}"),
        ),
        "gitlab" if hostname == "altssh.gitlab.com" => {
            ("GitLab".to_owned(), "https://gitlab.com".to_owned())
        }
        "gitlab" => (
            if hostname == "gitlab.com" {
                "GitLab"
            } else {
                "GitLab Self-Hosted"
            }
            .to_owned(),
            format!("https://{host}"),
        ),
        "azure-devops" => ("Azure DevOps".to_owned(), format!("https://{host}")),
        "bitbucket" if hostname == "bitbucket.org" => {
            ("Bitbucket".to_owned(), "https://bitbucket.org".to_owned())
        }
        "bitbucket" => (
            "Bitbucket Self-Hosted".to_owned(),
            format!("https://{host}"),
        ),
        _ => (host.clone(), format!("https://{host}")),
    };
    Some(json!({ "kind": kind, "name": name, "baseUrl": base_url }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_each_forge_as_its_definition_does() {
        assert_eq!(
            recognize("git@github.com:acme/demo.git").unwrap(),
            json!({ "kind": "github", "name": "GitHub", "baseUrl": "https://github.com" })
        );
        assert_eq!(
            recognize("https://gitlab.example.com:8443/acme/demo.git").unwrap(),
            json!({
                "kind": "gitlab",
                "name": "GitLab Self-Hosted",
                "baseUrl": "https://gitlab.example.com:8443",
            })
        );
        assert_eq!(
            recognize("https://git.example.org/acme/demo.git").unwrap(),
            json!({
                "kind": "unknown",
                "name": "git.example.org",
                "baseUrl": "https://git.example.org",
            })
        );
        assert_eq!(recognize("/srv/git/demo.git"), None);
    }
}
