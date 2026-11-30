//! The model and modes of a thread, or of a new one, and their pickers.

use super::*;

impl Workspace {
    /// The model and modes of what the main view shows: the selected thread,
    /// or the new thread in a project.
    pub(super) fn current_settings(
        &self,
        target: &Target,
    ) -> Option<(ModelSelection, String, String)> {
        match target {
            Target::Thread(id) => self
                .shell()
                .threads
                .iter()
                .find(|thread| &thread.id == id)
                .map(|thread| {
                    (
                        thread.model_selection.clone(),
                        thread.runtime_mode.clone(),
                        thread.interaction_mode.clone(),
                    )
                }),
            Target::Draft(project) => {
                new_thread::resolve(self.shell(), project, &self.draft_overrides)
            }
        }
    }

    pub(super) fn set_model(
        &mut self,
        target: Target,
        model: ModelSelection,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.model = Some(model),
            Target::Thread(id) => {
                if let Some((current, _, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_model(id, &current, model)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn set_runtime_mode(&mut self, target: Target, mode: &str, cx: &mut Context<Self>) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.runtime_mode = Some(mode.to_owned()),
            Target::Thread(id) => {
                if let Some((_, current, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_runtime_mode(id, &current, mode)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn set_interaction_mode(
        &mut self,
        target: Target,
        mode: &str,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.interaction_mode = Some(mode.to_owned()),
            Target::Thread(id) => {
                if let Some((_, _, current)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_interaction_mode(id, &current, mode)
                    && let Some(backend) = self.backend()
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    /// The model, runtime mode and plan pickers of the thread or new thread on
    /// screen. A change to a thread goes to the server and shows once the
    /// shell reports it.
    pub(super) fn render_settings(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (t, locale) = (t(cx), l10n::locale(cx));
        let settings = self.current_settings(&target);
        let current = settings
            .as_ref()
            .and_then(|(model, _, _)| self.models.iter().find(|choice| choice.is(model)))
            .cloned();
        let model_label = match (&current, &settings) {
            (Some(choice), _) => format!("{} · {}", choice.provider, choice.name),
            // A model the server no longer lists, from an older thread.
            (None, Some((model, _, _))) => model
                .0
                .get("model")
                .and_then(|model| model.as_str())
                .unwrap_or(t.model)
                .to_owned(),
            (None, None) => t.choose_a_model.to_owned(),
        };
        let runtime = settings
            .as_ref()
            .map(|(_, runtime, _)| runtime.clone())
            .unwrap_or_default();
        let plan = settings
            .as_ref()
            .is_some_and(|(_, _, interaction)| interaction == modes::PLAN_INTERACTION_MODE);
        let runtime_modes = modes::runtime_modes(
            current
                .as_ref()
                .and_then(|choice| choice.runtime_modes.as_deref()),
        );
        let plan_mode = current.as_ref().is_some_and(|choice| choice.plan_mode);
        let workspace = cx.weak_entity();
        let option_controls: Vec<AnyElement> = match (&current, &settings) {
            (Some(choice), Some((selection, _, _))) => choice
                .options
                .iter()
                .map(|option| self.render_option(&target, selection, option, cx))
                .collect(),
            _ => Vec::new(),
        };

        let opened = workspace.clone();
        let model_picker = {
            let (models, workspace, target) =
                (self.models.clone(), workspace.clone(), target.clone());
            Button::new("model-picker")
                .ghost()
                .small()
                .label(format!("{model_label} ▾"))
                .disabled(models.is_empty())
                .track_focus(&self.model_picker_focus)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    models.iter().fold(menu, |menu, choice| {
                        let (selection, workspace, target) =
                            (choice.selection(), workspace.clone(), target.clone());
                        menu.item(
                            PopupMenuItem::new(format!("{} · {}", choice.provider, choice.name))
                                .checked(current.as_ref() == Some(choice))
                                .on_click(move |_, _, cx| {
                                    let (selection, target) = (selection.clone(), target.clone());
                                    let _ = workspace.update(cx, |this, cx| {
                                        this.set_model(target, selection, cx)
                                    });
                                }),
                        )
                    })
                })
                .on_open_change(picker_opened(&opened, Picker::Model))
        };
        let mode_picker = {
            let (workspace, target, runtime) = (workspace.clone(), target.clone(), runtime.clone());
            Button::new("mode-picker")
                .ghost()
                .small()
                .label(format!("{} ▾", modes::runtime_mode_label(&runtime, locale)))
                .disabled(settings.is_none())
                .track_focus(&self.mode_picker_focus)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    runtime_modes.iter().fold(menu, |menu, mode| {
                        let (workspace, target, id) = (workspace.clone(), target.clone(), mode.id);
                        menu.item(
                            PopupMenuItem::new(mode.label(locale))
                                .checked(mode.id == runtime)
                                .on_click(move |_, _, cx| {
                                    let target = target.clone();
                                    let _ = workspace.update(cx, |this, cx| {
                                        this.set_runtime_mode(target, id, cx)
                                    });
                                }),
                        )
                    })
                })
                .on_open_change(picker_opened(&opened, Picker::Mode))
        };
        let plan_toggle = plan_mode.then(|| {
            let (workspace, target) = (workspace.clone(), target.clone());
            let button = Button::new("plan-toggle")
                .small()
                .label(t.plan)
                .tooltip(t.plan_tooltip)
                .on_click(move |_, _, cx| {
                    let target = target.clone();
                    let next = if plan {
                        modes::DEFAULT_INTERACTION_MODE
                    } else {
                        modes::PLAN_INTERACTION_MODE
                    };
                    let _ = workspace
                        .update(cx, |this, cx| this.set_interaction_mode(target, next, cx));
                });
            if plan {
                button.primary()
            } else {
                button.ghost()
            }
        });
        h_flex()
            .flex_none()
            .gap_1()
            .children(plan_toggle)
            .child(mode_picker)
            .child(model_picker)
            .children(option_controls)
    }

    /// A control for one option of the current model: a dropdown for a
    /// choice, a toggle for a flag.
    pub(super) fn render_option(
        &self,
        target: &Target,
        selection: &ModelSelection,
        option: &OptionDescriptor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = models::option_value(selection, option);
        let workspace = cx.weak_entity();
        let id = SharedString::from(format!("option-{}", option.id));
        match (&option.kind, value) {
            (OptionKind::Select { options }, OptionValue::Choice(current)) => {
                let label = options
                    .iter()
                    .find(|choice| choice.id == current)
                    .map_or(current.as_str(), |choice| choice.label.as_str());
                let (options, option_id, selection, target) = (
                    options.clone(),
                    option.id.clone(),
                    selection.clone(),
                    target.clone(),
                );
                Button::new(id)
                    .ghost()
                    .small()
                    .label(format!("{}: {label} ▾", option.label))
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        options.iter().fold(menu, |menu, choice| {
                            let next = models::with_option(
                                &selection,
                                &option_id,
                                OptionValue::Choice(choice.id.clone()),
                            );
                            let (workspace, target) = (workspace.clone(), target.clone());
                            menu.item(
                                PopupMenuItem::new(choice.label.clone())
                                    .checked(choice.id == current)
                                    .on_click(move |_, _, cx| {
                                        let (next, target) = (next.clone(), target.clone());
                                        let _ = workspace.update(cx, |this, cx| {
                                            this.set_model(target, next, cx)
                                        });
                                    }),
                            )
                        })
                    })
                    .into_any_element()
            }
            (_, value) => {
                let on = value == OptionValue::Flag(true);
                let next = models::with_option(selection, &option.id, OptionValue::Flag(!on));
                let target = target.clone();
                let button = Button::new(id)
                    .small()
                    .label(option.label.clone())
                    .on_click(move |_, _, cx| {
                        let (next, target) = (next.clone(), target.clone());
                        let _ = workspace.update(cx, |this, cx| this.set_model(target, next, cx));
                    });
                if on { button.primary() } else { button.ghost() }.into_any_element()
            }
        }
    }
}

/// Keeps which picker is open, so its shortcut closes it again, and puts
/// focus back where it was once a picker a shortcut opened closes.
pub(super) fn picker_opened(
    workspace: &WeakEntity<Workspace>,
    picker: Picker,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let workspace = workspace.clone();
    move |open, window, cx| {
        // The workspace outlives its pickers.
        let _ = workspace.update(cx, |this, cx| {
            if *open {
                this.open_picker = Some(picker);
                return;
            }
            if this.open_picker == Some(picker) {
                this.open_picker = None;
            }
            // A shortcut left focus on the trigger; give it back.
            let trigger = match picker {
                Picker::Model => &this.model_picker_focus,
                Picker::Mode => &this.mode_picker_focus,
                Picker::Workspace => &this.git.workspace_focus,
            };
            if let Some(before) = this.focus_before_picker.take()
                && trigger.is_focused(window)
            {
                before.focus(window, cx);
            }
        });
    }
}
