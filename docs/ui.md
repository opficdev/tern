# UI

## Presenting screens

T3 Code shows some screens as overlays and others beside the sidebar, with no rule. tern follows the Orca app instead. Pick the kind by what the screen is for, and keep every screen of a kind the same.

- **Page:** a destination of its own, such as settings, the archive or usage. It replaces the main area and remembers the view it replaced. Esc or a Back control returns to that view. Settings also replaces the sidebar with its own section list and search.
- **Right panel:** about the thread on screen, such as a file, a diff, a device or a pull request. It opens beside the conversation and keeps it in view. There is one panel area, with a tab per open item. Tools, the fixed views such as the device or the pull request, come first in the order the user keeps, and the user can hide one. Items opened from the conversation, such as a file or a diff, follow them. Closing the last tab hides the panel, and dragging its edge resizes it.
- **Dialog:** a short task or a confirmation, such as renaming, deleting, adding a project or picking a folder. It is centered with a dimmed backdrop, and Esc or Cancel closes it.
- **Palette:** a quick picker, such as commands, files or threads. It opens near the top center, filters as you type, and Esc closes it.
- **Popover or menu:** a small choice anchored to the control that opened it, such as a model, a mode, a snooze or a context menu.

## Placing dialogs and palettes

Dialogs and palettes are placed against the whole window, not the main area beside the sidebar, as T3 Code places them (`upstream/apps/web/src/components/ui/dialog.tsx`, `command.tsx` and `dialog-styles.ts`).

- **Backdrop:** covers the window and fades in over 200ms. Clicking it closes the dialog or palette.
- **Dialog:** centered both ways, at most 32rem wide.
- **Palette:** centered across the window. Its top sits at about a quarter of the window height, never closer than 10% of the height or just under the title bar. It is at most 36rem wide and 420px tall, and its list scrolls inside.
- **Look and motion:** both have rounded corners (1rem), a border and the popover background. They enter from opacity 0 at 98% scale over 200ms, ease-in-out. They never slide in from an edge.

## Look

tern looks like the Orca app. Its values come from Orca's renderer bundle (`client-*.css` holds the theme variables).

### Theme

- tern has one light and one dark theme, `tern Light` and `tern Dark`, in `crates/app/themes/tern.json`. They are gpui-component theme JSON, built into the binary and registered in `ThemeRegistry` by `crates/app/src/theme.rs`. `prefs::apply_appearance` installs them before it switches light or dark.
- The JSON maps Orca's variables onto every gpui-component theme color: background, foreground, card and popover, primary, secondary, muted, accent, destructive (`danger`), border, input, ring, the sidebar set, list and table hover and active, scrollbar, tabs, title and status bar, success, warning, info and the charts.
- Corners are Orca's: `radius` 8px (`rounded-md`), `radius.lg` 10px (`rounded-lg`).
- To change a color, change the JSON. Hovers and pressed states are written out there too, a step darker in light and lighter in dark.

| Theme color | Light | Dark | For |
| --- | --- | --- | --- |
| `background` | `#ffffff` | `#0a0a0a` | the page |
| `foreground` | `#0a0a0a` | `#f0f0f0` | primary text |
| `muted_foreground` | `#696969` | `#acacac` | secondary text, icons at rest |
| `muted`, `secondary` | `#f5f5f5` | `#262626` | quiet fills, secondary buttons |
| `accent` | `#f5f5f5` | `#404040` | hover and open fills (ghost buttons use it at half strength in dark) |
| `border` | `#e5e5e5` | `#ffffff12` | borders and dividers |
| `input` | `#e5e5e5` | `#ffffff26` | field borders |
| `ring` | `#a1a1a1` | `#737373` | focus rings |
| `primary` | `#171717` | `#e5e5e5` | the one main action |
| `popover` | `#ffffff` | `#171717` | menus, dialogs, cards over the page |
| `sidebar` | `#fafafa` | `#171717` | the sidebar, title bar and status bar |
| `success` | `#147638` | `#86efac` | done, added |
| `warning` | `#ca8a04` | `#eab308` | needs attention, approvals |
| `danger` | `#e40014` | `#ff6568` | errors, removed, destructive confirms |
| `info`, `link` | `#0969da` | `#4493f8` | links, questions |

### Rules

- **Buttons:**
  - `primary` only for a screen's one main action, such as send or the confirm of a dialog
  - `ghost` for toolbar and inline actions, usually an icon with a tooltip
  - `outline` or `secondary` for the other actions beside a main one
  - `danger` only for the confirm of a destructive action, such as delete, remove or rewind
  - A toggle is `ghost` with `selected` while on, not `primary`.
- **Colors:** only theme colors, never a literal color in `crates/app`. Status comes from `success`, `warning` and `danger`. The few colors that are not theme colors, such as a provider's brand mark, live in `crates/app/src/theme.rs`. CI runs `scripts/check-colors.sh`, which fails on a color literal anywhere else.
- **Text:** `foreground` for primary text, `muted_foreground` for secondary text.
