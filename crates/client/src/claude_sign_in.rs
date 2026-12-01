//! Whether the Claude Code CLI on this Mac is signed in, and to which
//! account, so tern notices a sign-in or sign-out made with the CLI without
//! waiting for the server's next check.
//!
//! The CLI keeps its account under `oauthAccount` in `~/.claude.json`, or in
//! `$CLAUDE_CONFIG_DIR/.claude.json`, and removes it on sign-out. The file is
//! rewritten often for other reasons, so the account is compared, not the
//! file's modified time.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

/// How often tern looks at the file.
pub const POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Where the CLI keeps its account: in the config folder it is told to use,
/// or in the home folder.
pub fn config_path(home: &Path, config_dir: Option<&OsStr>) -> PathBuf {
    match config_dir.filter(|dir| !dir.is_empty()) {
        Some(dir) => Path::new(dir).join(".claude.json"),
        None => home.join(".claude.json"),
    }
}

/// The account the CLI is signed in to, with its organization, whose limits
/// apply, from the text of its config file, or `None` when it is signed out.
pub fn account(config: &str) -> Option<String> {
    let value: Value = serde_json::from_str(config).ok()?;
    let account = value.get("oauthAccount")?;
    let field = |key: &str| account.get(key)?.as_str().filter(|id| !id.is_empty());
    let id = field("accountUuid").or_else(|| field("emailAddress"))?;
    Some(match field("organizationUuid") {
        Some(organization) => format!("{id}/{organization}"),
        None => id.to_owned(),
    })
}

/// What tern last saw of the sign-in.
#[derive(Debug, Default)]
pub struct SignInWatch {
    seen: Option<Seen>,
}

#[derive(Debug)]
struct Seen {
    modified: Option<SystemTime>,
    account: Option<String>,
}

impl SignInWatch {
    /// The account signed in at the last look, or `None` when signed out or
    /// before the first look.
    pub fn signed_in(&self) -> Option<&str> {
        self.seen.as_ref()?.account.as_deref()
    }

    /// Takes the config file's modified time, or `None` when there is no
    /// file, and reads the account with `read` only when that time changed.
    /// Returns whether the account changed since the last look; the first
    /// look only remembers it.
    pub fn changed(
        &mut self,
        modified: Option<SystemTime>,
        read: impl FnOnce() -> Option<String>,
    ) -> bool {
        if let Some(seen) = &self.seen
            && seen.modified == modified
        {
            return false;
        }
        let account = modified.and_then(|_| read());
        let changed = self
            .seen
            .as_ref()
            .is_some_and(|seen| seen.account != account);
        self.seen = Some(Seen { modified, account });
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_account_is_the_oauth_account_and_none_when_signed_out() {
        let signed_in = r#"{"numStartups": 3, "oauthAccount": {"accountUuid": "a-1", "emailAddress": "me@example.com", "organizationUuid": "o-1"}}"#;
        assert_eq!(account(signed_in).as_deref(), Some("a-1/o-1"));
        let by_email = r#"{"oauthAccount": {"emailAddress": "me@example.com"}}"#;
        assert_eq!(account(by_email).as_deref(), Some("me@example.com"));
        assert_eq!(account(r#"{"numStartups": 3}"#), None);
        assert_eq!(account("not json"), None);
    }

    #[test]
    fn the_config_follows_claude_config_dir() {
        let home = Path::new("/Users/me");
        assert_eq!(config_path(home, None), Path::new("/Users/me/.claude.json"));
        assert_eq!(
            config_path(home, Some(OsStr::new("/tmp/claude"))),
            Path::new("/tmp/claude/.claude.json")
        );
        assert_eq!(
            config_path(home, Some(OsStr::new(""))),
            Path::new("/Users/me/.claude.json")
        );
    }

    #[test]
    fn only_a_change_of_account_counts() {
        let t = |seconds: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        let mut watch = SignInWatch::default();
        // The first look remembers.
        assert_eq!(watch.signed_in(), None);
        assert!(!watch.changed(t(1), || Some("a-1".into())));
        assert_eq!(watch.signed_in(), Some("a-1"));
        // An unchanged file is not read again.
        assert!(!watch.changed(t(1), || panic!("read an unchanged file")));
        // Rewritten for something else: same account.
        assert!(!watch.changed(t(2), || Some("a-1".into())));
        // Signed out, then in to another account, then the file is gone.
        assert!(watch.changed(t(3), || None));
        assert!(watch.changed(t(4), || Some("b-2".into())));
        assert!(watch.changed(None, || panic!("read a missing file")));
        assert!(!watch.changed(None, || panic!("read a missing file")));
    }
}
