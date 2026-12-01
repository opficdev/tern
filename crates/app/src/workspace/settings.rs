//! The model and modes of a thread, or of a new one, and their pickers.

use super::*;
use tern_client::provider_status::{self, NoticeKind};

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
            Target::Draft(project) => new_thread::resolve(
                self.shell(),
                project,
                &self.draft_overrides,
                self.providers(),
            ),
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

    /// The target of the pickers: the new thread on screen, else the
    /// selected thread.
    pub(super) fn settings_target(&self) -> Option<Target> {
        match (self.draft.clone(), self.selected.clone()) {
            (Some(project), _) => Some(Target::Draft(project)),
            (None, Some(thread)) => Some(Target::Thread(thread)),
            (None, None) => None,
        }
    }

    /// The plan toggle of the thread or new thread on screen, for the top
    /// bar, as an icon that stays filled while the plan mode is on. A change to a thread goes to the server and
    /// shows once the shell reports it.
    pub(super) fn render_settings(
        &self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = t(cx);
        let settings = self.current_settings(&target);
        let current = settings
            .as_ref()
            .and_then(|(model, _, _)| self.models.iter().find(|choice| choice.is(model)));
        let plan = settings
            .as_ref()
            .is_some_and(|(_, _, interaction)| interaction == modes::PLAN_INTERACTION_MODE);
        let plan_mode = current.is_some_and(|choice| choice.plan_mode);
        let workspace = cx.weak_entity();
        let plan_toggle = plan_mode.then(|| {
            let (workspace, target) = (workspace.clone(), target.clone());
            look::icon_button("plan-toggle", Lucide::ListTodo, t.plan_tooltip)
                .selected(plan)
                .on_click(move |_, _, cx| {
                    let target = target.clone();
                    let next = if plan {
                        modes::DEFAULT_INTERACTION_MODE
                    } else {
                        modes::PLAN_INTERACTION_MODE
                    };
                    let _ = workspace
                        .update(cx, |this, cx| this.set_interaction_mode(target, next, cx));
                })
        });
        h_flex().flex_none().gap_1().children(plan_toggle)
    }

    /// The permission mode control in the composer: a shield that says how
    /// much the agent may do alone, opening the runtime mode menu.
    pub(crate) fn render_mode_control(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.settings_target()?;
        let locale = l10n::locale(cx);
        let settings = self.current_settings(&target);
        let current = settings
            .as_ref()
            .and_then(|(model, _, _)| self.models.iter().find(|choice| choice.is(model)))
            .cloned();
        let runtime = settings
            .as_ref()
            .map(|(_, runtime, _)| runtime.clone())
            .unwrap_or_default();
        let runtime_modes = modes::runtime_modes(
            current
                .as_ref()
                .and_then(|choice| choice.runtime_modes.as_deref()),
        );
        let icon = match runtime.as_str() {
            "approval-required" => Lucide::ShieldCheck,
            "full-access" => Lucide::ShieldAlert,
            _ => Lucide::Shield,
        };
        let workspace = cx.weak_entity();
        let opened = workspace.clone();
        let (workspace, target, label) = (
            workspace.clone(),
            target.clone(),
            modes::runtime_mode_label(&runtime, locale),
        );
        let control = look::icon_button("mode-picker", icon, label)
            .disabled(settings.is_none())
            .track_focus(&self.mode_picker_focus)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                runtime_modes.iter().fold(menu, |menu, mode| {
                    let (workspace, target, id) = (workspace.clone(), target.clone(), mode.id);
                    menu.item(
                        PopupMenuItem::new(mode.label(locale))
                            .checked(mode.id == runtime)
                            .on_click(move |_, _, cx| {
                                let target = target.clone();
                                let _ = workspace
                                    .update(cx, |this, cx| this.set_runtime_mode(target, id, cx));
                            }),
                    )
                })
            })
            .on_open_change(picker_opened(&opened, Picker::Mode));
        Some(control.into_any_element())
    }

    /// The commands and skills of the provider the composer sends to, for
    /// its `/` menu.
    pub(crate) fn command_catalog(&self) -> CommandCatalog {
        let provider = self.settings_target().and_then(|target| {
            let (selection, _, _) = self.current_settings(&target)?;
            let instance = selection.0.get("instanceId")?.as_str()?.to_owned();
            let config = self.servers.active()?.config.as_ref()?;
            config
                .providers
                .iter()
                .find(|provider| provider.instance_id == instance)
        });
        let Some(provider) = provider else {
            return CommandCatalog::default();
        };
        let folder = self.composer_folder();
        let catalog = tern_client::composer_menu::catalog(provider, folder.as_deref());
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let mut skills = catalog.skills.to_vec();
        #[cfg(debug_assertions)]
        skills.extend(crate::thread_view::debug_mcp_skills());
        CommandCatalog {
            commands: catalog.commands.to_vec(),
            skills,
        }
    }

    /// The model control in the composer: the model and its first choice (such as the reasoning effort) in muted text.
    /// It opens one menu with the models and the current model's options.
    pub(crate) fn render_model_control(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.settings_target()?;
        let t = t(cx);
        let settings = self.current_settings(&target);
        let current = settings
            .as_ref()
            .and_then(|(model, _, _)| self.models.iter().find(|choice| choice.is(model)))
            .cloned();
        let name = match (&current, &settings) {
            (Some(choice), _) => choice.name.clone(),
            // A model the server no longer lists, from an older thread.
            (None, Some((model, _, _))) => model
                .0
                .get("model")
                .and_then(|model| model.as_str())
                .unwrap_or(t.model)
                .to_owned(),
            (None, None) => t.choose_a_model.to_owned(),
        };
        let selection = settings.as_ref().map(|(selection, _, _)| selection.clone());
        // The first choice the model offers, such as its reasoning effort.
        let effort = current
            .as_ref()
            .zip(selection.as_ref())
            .and_then(|(choice, selection)| {
                choice.options.iter().find_map(|option| {
                    let OptionKind::Select { options, .. } = &option.kind else {
                        return None;
                    };
                    let OptionValue::Choice(value) = models::option_value(selection, option) else {
                        return None;
                    };
                    let label = options.iter().find(|choice| choice.id == value).map_or(
                        value.clone(),
                        |choice| {
                            crate::l10n::choice_name(cx, &option.id, &choice.id, &choice.label)
                        },
                    );
                    Some(label)
                })
            });
        let muted = cx.theme().muted_foreground;
        let workspace = cx.weak_entity();
        let opened = workspace.clone();
        let models = self.models.clone();
        // The kind of each provider, for its mark over its models.
        let drivers: Vec<(String, Option<String>)> = self
            .providers()
            .iter()
            .map(|provider| (provider.instance_id.clone(), provider.driver.clone()))
            .collect();
        let button = Button::new("model-picker")
            .ghost()
            .small()
            .disabled(models.is_empty())
            .track_focus(&self.model_picker_focus)
            .tooltip(t.choose_a_model)
            .child(
                h_flex()
                    .gap_1p5()
                    .child(name)
                    .children(effort.map(|effort| div().text_color(muted).child(effort)))
                    .child(Icon::new(Lucide::ChevronDown).size_3p5().text_color(muted)),
            )
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, cx| {
                // Only providers that can run offer models, as upstream's
                // picker leaves the rest out. The trigger still names a
                // thread's model from one that cannot. Each provider's models
                // sit under its name, once, even when it is the only one.
                let menu = models.iter().enumerate().fold(
                    menu.scrollable(true),
                    |menu, (index, choice)| {
                        let first =
                            index == 0 || models[index - 1].instance_id != choice.instance_id;
                        let menu = if first {
                            let menu = if index == 0 { menu } else { menu.separator() };
                            let driver = drivers
                                .iter()
                                .find(|(instance, _)| instance == &choice.instance_id)
                                .and_then(|(_, driver)| driver.clone());
                            menu.item(provider_heading(choice.provider.clone(), driver))
                        } else {
                            menu
                        };
                        let (next, workspace, target) =
                            (choice.selection(), workspace.clone(), target.clone());
                        menu.item(
                            PopupMenuItem::new(choice.name.clone())
                                .checked(current.as_ref() == Some(choice))
                                .on_click(move |_, _, cx| {
                                    let (next, target) = (next.clone(), target.clone());
                                    let _ = workspace
                                        .update(cx, |this, cx| this.set_model(target, next, cx));
                                }),
                        )
                    },
                );
                let (Some(choice), Some(selection)) = (&current, &selection) else {
                    return menu;
                };
                choice.options.iter().fold(menu, |menu, option| {
                    option_items(menu, option, selection, &workspace, &target, cx)
                })
            })
            .on_open_change(picker_opened(&opened, Picker::Model));
        Some(button.into_any_element())
    }

    /// The notice above the composer when the provider it sends to cannot
    /// run: why, what to do, and a button that checks again. Sending stays
    /// open, as upstream leaves it, and the server says why it failed.
    ///
    /// Ported from `ProviderStatusBanner` in
    /// `upstream/apps/web/src/components/chat/ProviderStatusBanner.tsx`.
    pub(crate) fn render_provider_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.settings_target()?;
        let selection = self
            .current_settings(&target)
            .map(|(selection, _, _)| selection);
        let notice = provider_status::notice(
            self.providers(),
            selection.as_ref(),
            matches!(target, Target::Draft(_)),
        )?;
        let t = t(cx);
        let theme = cx.theme();
        let (icon, color) = match notice.kind {
            NoticeKind::Limited => (Lucide::TriangleAlert, theme.warning),
            _ => (Lucide::CircleAlert, theme.danger),
        };
        let title = (t.provider_notice_title)(notice.kind, &notice.provider);
        // A failed check carries the server's own reason, which says more
        // than ours. A sign-in or install has one thing to do.
        let hint = match (notice.kind, notice.detail) {
            (NoticeKind::Unavailable | NoticeKind::Limited, Some(detail)) => detail,
            (kind, _) => (t.provider_notice_hint)(kind, &notice.provider),
        };
        let instance = notice.instance_id;
        let refresh = Button::new("refresh-providers")
            .ghost()
            .small()
            .icon(Icon::new(Lucide::RefreshCw).size_3p5())
            .label(t.refresh_providers)
            .loading(self.providers_refreshing)
            .disabled(self.providers_refreshing || self.backend().is_none())
            .on_click(
                cx.listener(move |this, _, _, cx| this.refresh_providers(instance.clone(), cx)),
            );
        let notice = h_flex()
            .id("provider-notice")
            .gap_2()
            .pl_3()
            .pr_1p5()
            .py_2()
            .rounded(px(look::RADIUS_XL))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_xs()
            .child(Icon::new(icon).size_3p5().flex_none().text_color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .text_xs()
                    .child(div().font_medium().child(title))
                    .child(div().text_color(theme.muted_foreground).child(hint)),
            )
            .child(div().flex_none().child(refresh));
        Some(notice.into_any_element())
    }

    /// Asks the active server to check `instance` again, or every provider.
    fn refresh_providers(&mut self, instance: Option<String>, cx: &mut Context<Self>) {
        if let Some(backend) = self.backend() {
            backend.refresh_providers(instance);
            self.providers_refreshing = true;
            cx.notify();
        }
    }

    /// Takes in how a check of the providers ended. What it found arrives
    /// on the config stream.
    pub(super) fn providers_refreshed(
        &mut self,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        self.providers_refreshing = false;
        if let Err(error) = result {
            self.error = Some(error.into());
        }
        cx.notify();
    }
}

/// The heading over a provider's models in the model menu: its mark and its
/// name in muted text, which cannot be picked.
fn provider_heading(name: String, driver: Option<String>) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        h_flex()
            .gap_1p5()
            .text_xs()
            .font_medium()
            .text_color(cx.theme().muted_foreground)
            .child(status_bar::provider_icon(driver.as_deref(), 13., cx))
            .child(name.clone())
    })
    .disabled(true)
}

/// The entries of the model menu for one option of the current model: a
/// heading and its choices, or a checked item for a flag.
fn option_items(
    menu: PopupMenu,
    option: &OptionDescriptor,
    selection: &ModelSelection,
    workspace: &WeakEntity<Workspace>,
    target: &Target,
    cx: &App,
) -> PopupMenu {
    let value = models::option_value(selection, option);
    let set = |next: ModelSelection| {
        let (workspace, target) = (workspace.clone(), target.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let (next, target) = (next.clone(), target.clone());
            let _ = workspace.update(cx, |this, cx| this.set_model(target, next, cx));
        }
    };
    match (&option.kind, value) {
        (OptionKind::Select { options, .. }, OptionValue::Choice(current)) => options.iter().fold(
            menu.separator()
                .label(crate::l10n::option_name(cx, &option.id, &option.label)),
            |menu, choice| {
                let next = models::with_option(
                    selection,
                    &option.id,
                    OptionValue::Choice(choice.id.clone()),
                );
                menu.item(
                    PopupMenuItem::new(crate::l10n::choice_name(
                        cx,
                        &option.id,
                        &choice.id,
                        &choice.label,
                    ))
                    .checked(choice.id == current)
                    .on_click(set(next)),
                )
            },
        ),
        (_, value) => {
            let on = value == OptionValue::Flag(true);
            let next = models::with_option(selection, &option.id, OptionValue::Flag(!on));
            menu.separator().item(
                PopupMenuItem::new(crate::l10n::option_name(cx, &option.id, &option.label))
                    .checked(on)
                    .on_click(set(next)),
            )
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
