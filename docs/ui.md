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
