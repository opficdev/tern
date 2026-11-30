//! Dialogs that rename and remove threads and projects.

use super::*;

/// Asks for a new title in a dialog, with `title` selected, and passes what
/// the user saves to `save`.
pub(super) fn rename_dialog(
    heading: &'static str,
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut App) + 'static,
) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
    let focus = std::cell::Cell::new(true);
    let save = std::rc::Rc::new(save);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            input.focus_handle(cx).focus(window, cx);
            // Typing replaces the old title, as in other rename fields.
            input.update(cx, |input, cx| input.select_all(window, cx));
        }
        let field = Input::new(&input);
        let (input, save) = (input.clone(), save.clone());
        let confirm = move |window: &mut Window, cx: &mut App| {
            let value = input.read(cx).value();
            save(&value, cx);
            window.close_dialog(cx);
        };
        let on_button = confirm.clone();
        dialog
            .title(heading)
            .child(field)
            // A plain dialog draws no buttons of its own, but Enter confirms it.
            .on_ok(move |_, window, cx| {
                confirm(window, cx);
                false
            })
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|button| button.label("Cancel")))
                    .child(
                        Button::new("rename")
                            .primary()
                            .label("Save")
                            .on_click(move |_, window, cx| on_button(window, cx)),
                    ),
            )
    });
}

pub(super) fn rename_thread_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    rename_dialog("Rename thread", title, window, cx, move |value, cx| {
        if let Some(command) = command::rename_thread(thread.clone(), &current, value) {
            dispatch(&workspace, command, cx);
        }
    });
}

pub(super) fn rename_project_dialog(
    id: ProjectId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    rename_dialog("Rename project", title, window, cx, move |value, cx| {
        if let Some(mutation) = project::rename(id.clone(), &current, value) {
            mutate(&workspace, mutation, cx);
        }
    });
}

pub(super) fn remove_project_dialog(
    id: ProjectId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (id, workspace) = (id.clone(), workspace.clone());
        alert
            .title("Remove project?")
            .description(format!(
                "“{title}” and its threads will be removed from the server. Its folder stays on disk."
            ))
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                mutate(&workspace, project::remove(id.clone()), cx);
                true
            })
    });
}

/// Sends a project change through the workspace's backend.
pub(super) fn mutate(workspace: &WeakEntity<Workspace>, mutation: ProjectMutation, cx: &mut App) {
    let _ = workspace.update(cx, |workspace, _| {
        if let Some(backend) = &workspace.backend {
            backend.mutate_project(mutation);
        }
    });
}

pub(super) fn delete_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (thread, workspace) = (thread.clone(), workspace.clone());
        alert
            .title("Delete thread?")
            .description(format!(
                "“{title}” and its history will be deleted. This cannot be undone."
            ))
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                dispatch(&workspace, command::delete_thread(thread.clone()), cx);
                true
            })
    });
}
