# gpui-component 0.11.0, patched for tern

This is [gpui-component](https://github.com/longbridge/gpui-kit) 0.11.0 as published on crates.io, which tern uses through `gpui-kit`. The workspace's `[patch.crates-io]` puts it in place of the registry crate. It is not a workspace member: it is not linted or tested with tern, and its tests, `[[test]]` targets and dev-dependencies are dropped.

## What tern changes

Nothing yet.

## Updating

To move to a newer gpui-component, replace everything here but this file with the new crate, drop its tests and dev-dependencies from `Cargo.toml` again, then apply the changes above again. `gpui-kit` and `gpui-component` must stay on the same version.
