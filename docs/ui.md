# UI

## Presenting screens

T3 Code shows some screens as overlays and others beside the sidebar, with no rule. tern follows the Orca app instead. Pick the kind by what the screen is for, and keep every screen of a kind the same.

- **Page:** a destination of its own, such as settings, the archive or usage. It replaces the main area and remembers the view it replaced. Esc or a Back control returns to that view. Settings also replaces the sidebar with its own section list and search.
- **Right panel:** about the thread on screen, such as a file, a diff, a device or a pull request. It opens beside the conversation and keeps it in view. There is one panel area, with a tab per open item.
- **Dialog:** a short task or a confirmation, such as renaming, deleting, adding a project or picking a folder. It is centered with a dimmed backdrop, and Esc or Cancel closes it.
- **Palette:** a quick picker, such as commands, files or threads. It opens near the top center, filters as you type, and Esc closes it.
- **Popover or menu:** a small choice anchored to the control that opened it, such as a model, a mode, a snooze or a context menu.
