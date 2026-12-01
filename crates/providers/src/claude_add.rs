//! Adding a Claude account from the app: what tern keeps first, when the
//! sign-in counts as done, and which account the CLI ends on.
//!
//! tern keeps the account the CLI is signed in to, signs the CLI in to
//! another with `claude auth login` in a terminal on the server, as
//! upstream's onboarding runs it, and keeps that one too. The user then
//! keeps using it or goes back. Cancelling leaves the CLI on the account it
//! had, switching back when the CLI has already left it. The design is in
//! `docs/accounts.md`.

/// The thread the sign-in terminal belongs to on the server, the one
/// upstream's onboarding opens its sign-in terminal under.
pub const TERMINAL_THREAD: &str = "onboarding-agent-setup";

/// Where adding an account is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Keeping the account the CLI is signed in to now.
    Keeping,
    /// `claude auth login` runs in the terminal, waiting for the browser.
    SigningIn,
    /// The CLI signed in to `added`; tern asks whether to keep using it.
    Finished { added: String },
}

/// What came of keeping the account signed in now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// It is kept, with this id.
    Kept(String),
    /// Nobody was signed in, so there is nothing to keep.
    SignedOut,
    /// It could not be kept. Signing in to another would lose it.
    Failed,
}

/// What the user answers when the sign-in is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Keep using the account just added.
    KeepNew,
    /// Switch back to the account signed in before.
    GoBack,
}

/// Adding a Claude account, from the click to the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddClaude {
    /// The account the CLI was signed in to when the user asked.
    previous: Option<String>,
    phase: Phase,
}

impl AddClaude {
    /// Starts with the CLI signed in to `signed_in`, as the sign-in watch
    /// last saw. Nothing to keep when nobody is signed in.
    pub fn start(signed_in: Option<&str>) -> Self {
        Self {
            previous: signed_in.map(str::to_owned),
            phase: if signed_in.is_some() {
                Phase::Keeping
            } else {
                Phase::SigningIn
            },
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// The account signed in before, which cancelling goes back to.
    pub fn previous(&self) -> Option<&str> {
        self.previous.as_deref()
    }

    /// Takes in what keeping the account signed in now came to, and says
    /// whether the sign-in may start. It may not when the account could not
    /// be kept, since the sign-in would replace it.
    pub fn kept(&mut self, kept: Kept) -> bool {
        if self.phase != Phase::Keeping {
            return false;
        }
        match kept {
            Kept::Kept(id) => {
                self.previous = Some(id);
                self.phase = Phase::SigningIn;
                true
            }
            Kept::SignedOut => {
                self.previous = None;
                self.phase = Phase::SigningIn;
                true
            }
            Kept::Failed => false,
        }
    }

    /// Takes in the account the sign-in watch sees now, and returns the
    /// account the sign-in added, once the CLI is on one other than before.
    /// Signing out on the way, as the CLI may, is not an end.
    pub fn signed_in(&mut self, now: Option<&str>) -> Option<String> {
        if self.phase != Phase::SigningIn {
            return None;
        }
        let added = now.filter(|now| Some(*now) != self.previous.as_deref())?;
        self.phase = Phase::Finished {
            added: added.to_owned(),
        };
        Some(added.to_owned())
    }

    /// Stops adding, with the CLI on `now`. Returns the account to switch
    /// back to: the one before, when the CLI has left it.
    pub fn cancel(self, now: Option<&str>) -> Option<String> {
        let previous = self.previous?;
        (now != Some(previous.as_str())).then_some(previous)
    }

    /// Ends with the user's answer, with the CLI on `now`. Returns the
    /// account to switch to, if the CLI is not on it already.
    pub fn choose(self, choice: Choice, now: Option<&str>) -> Option<String> {
        match choice {
            Choice::KeepNew => None,
            Choice::GoBack => self.cancel(now),
        }
    }

    /// Whether the finish prompt offers to go back: there was an account
    /// before, other than the one added.
    pub fn can_go_back(&self) -> bool {
        match &self.phase {
            Phase::Finished { added } => self
                .previous
                .as_deref()
                .is_some_and(|previous| previous != added),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_account_signed_in_before_signing_in() {
        let mut add = AddClaude::start(Some("a"));
        assert_eq!(add.phase(), &Phase::Keeping);
        // The watch saw nothing new while keeping.
        assert_eq!(add.signed_in(Some("b")), None);
        assert!(add.kept(Kept::Kept("a".into())));
        assert_eq!(add.phase(), &Phase::SigningIn);
        assert_eq!(add.previous(), Some("a"));
    }

    #[test]
    fn does_not_sign_in_when_the_account_could_not_be_kept() {
        let mut add = AddClaude::start(Some("a"));
        assert!(!add.kept(Kept::Failed));
        assert_eq!(add.phase(), &Phase::Keeping);
    }

    #[test]
    fn signs_in_at_once_when_nobody_is_signed_in() {
        let mut add = AddClaude::start(None);
        assert_eq!(add.phase(), &Phase::SigningIn);
        assert_eq!(add.signed_in(Some("b")), Some("b".into()));
        assert!(!add.can_go_back());
    }

    #[test]
    fn the_keep_names_the_account_kept() {
        // The CLI moved on between the watch's look and the keep.
        let mut add = AddClaude::start(Some("a"));
        add.kept(Kept::Kept("c".into()));
        assert_eq!(add.previous(), Some("c"));
        let mut add = AddClaude::start(Some("a"));
        add.kept(Kept::SignedOut);
        assert_eq!(add.previous(), None);
    }

    #[test]
    fn finishes_on_another_account_only() {
        let mut add = AddClaude::start(Some("a"));
        add.kept(Kept::Kept("a".into()));
        assert_eq!(add.signed_in(Some("a")), None);
        assert_eq!(add.signed_in(None), None);
        assert_eq!(add.phase(), &Phase::SigningIn);
        assert_eq!(add.signed_in(Some("b")), Some("b".into()));
        assert_eq!(add.phase(), &Phase::Finished { added: "b".into() });
        assert!(add.can_go_back());
        // Once finished, later changes are the user's own.
        assert_eq!(add.signed_in(Some("c")), None);
    }

    #[test]
    fn cancelling_goes_back_only_when_the_cli_left() {
        let start = || {
            let mut add = AddClaude::start(Some("a"));
            add.kept(Kept::Kept("a".into()));
            add
        };
        assert_eq!(start().cancel(Some("a")), None);
        assert_eq!(start().cancel(Some("b")), Some("a".into()));
        // The CLI signed out on the way.
        assert_eq!(start().cancel(None), Some("a".into()));
        assert_eq!(AddClaude::start(None).cancel(Some("b")), None);
    }

    #[test]
    fn the_answer_says_where_the_cli_ends() {
        let finished = || {
            let mut add = AddClaude::start(Some("a"));
            add.kept(Kept::Kept("a".into()));
            add.signed_in(Some("b"));
            add
        };
        assert_eq!(finished().choose(Choice::KeepNew, Some("b")), None);
        assert_eq!(
            finished().choose(Choice::GoBack, Some("b")),
            Some("a".into())
        );
        // Already back, by the CLI or a switch.
        assert_eq!(finished().choose(Choice::GoBack, Some("a")), None);
    }
}
