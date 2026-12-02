# markdown 1.0.0, patched for tern

This is [markdown-rs](https://github.com/wooorm/markdown-rs) 1.0.0 as published on crates.io, which tern and gpui-kit's text view parse Markdown with. The workspace's `[patch.crates-io]` puts it in place of the registry crate, so every Markdown view in tern uses it. It is not a workspace member: it is not linted or tested with tern, and its dev-dependencies are dropped from `Cargo.toml`.

## Updating

To move to a newer markdown-rs, replace everything here but this file with the new crate, then apply the changes above again.
