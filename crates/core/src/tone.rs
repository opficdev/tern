//! How a state reads at a glance, shared by the features that show one: a
//! pull request's state, checks and review, and a container's status.

/// How a state, a check or a review reads at a glance, which the app turns
/// into a theme color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Success,
    Warning,
    Danger,
    Muted,
    /// A merged pull request's own color.
    Merged,
}
