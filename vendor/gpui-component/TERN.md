# gpui-component 0.11.0, patched for tern

This is [gpui-component](https://github.com/longbridge/gpui-kit) 0.11.0 as published on crates.io, which tern uses through `gpui-kit`. The workspace's `[patch.crates-io]` puts it in place of the registry crate. It is not a workspace member: it is not linted or tested with tern, and its tests, `[[test]]` targets and dev-dependencies are dropped.

## What tern changes

A tooltip that takes over from another one, when the pointer moves from one trigger to the next, shows at once in its own place and at its own size. gpui-component slides it over from where the previous tooltip was and grows or shrinks it from the previous tooltip's size, so its text and shortcut move inside it while the pointer crosses a row of buttons, such as the top bar's. The first tooltip still rises 4px and fades in.

- `src/tooltip.rs`: `render_tooltip` draws `TooltipTransition::Switch` as the content alone, with no animation. `TooltipMotion`, `SLIDE_DURATION` and `natural_size`, which only the switch used, are removed, and so is the unit test of the switch's width (`switching_tooltips_animates_the_width`). The section starts at `// tern: a tooltip that takes over from another one`.

gpui-component 0.12.0 animates the switch the same way, and tern cannot replace the tooltip renderer from outside, because `WindowState` and `tooltip_renderer` are `pub(crate)`.

## Updating

To move to a newer gpui-component, replace everything here but this file with the new crate, drop its tests and dev-dependencies from `Cargo.toml` again, then apply the changes above again. `gpui-kit` and `gpui-component` must stay on the same version.
