# Git

## Commits in a pull request

A pull request keeps the size of one feature, but its commits are split into logical steps, so a reviewer can read it one step at a time. Each commit builds and passes `cargo test`.

A feature usually splits like this:

1. Wire types in `crates/protocol`.
2. Logic and its tests in `crates/core`, or in the feature's own crate (`docs/crates.md`).
3. The UI in `crates/app`.
4. English and Korean text in the feature's `text.rs`, or in `crates/ui/src/l10n.rs` for a feature that has none yet, when the UI step does not already carry it.

Refactors, renames and moves go in their own commits, ahead of the change that needs them, so the behavior change is not buried among them. Fixes from review go in new commits; do not rewrite pushed history unless asked.
