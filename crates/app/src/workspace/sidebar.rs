//! The sidebar: threads by project, the shelves below them, the archive, and search.

use super::*;

impl Workspace {
    /// A line under the search when the list below it would be empty.
    pub(super) fn sidebar_note(&self, cx: &App) -> Option<&'static str> {
        let t = t(cx);
        if let Some(archive) = &self.archive {
            return (self.archive_loaded && archive.threads.is_empty())
                .then_some(t.no_archived_threads);
        }
        let query = self.search.read(cx).value();
        let searching = !query.trim().is_empty();
        let every = Shelves {
            snoozed: true,
            settled: true,
        };
        let now = Timestamp::now();
        // Another server's threads are searched by title too.
        let none_match = self
            .servers
            .iter()
            .all(|(_, server)| server.shell.sidebar_order(&query, every, now).is_empty());
        (searching && none_match && self.found_in_messages(&query).is_empty())
            .then_some(t.no_thread_matches)
    }

    /// Switches the sidebar between the thread list and the archive.
    pub(super) fn toggle_archive(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.archive = match self.archive {
            Some(_) => None,
            None => {
                if let Some(backend) = self.backend() {
                    backend.get_archived();
                }
                self.archive_loaded = false;
                Some(ArchivedShellSnapshot::default())
            }
        };
        cx.notify();
    }

    pub(super) fn archived_item(
        &self,
        thread: &ThreadShell,
        cx: &mut Context<Self>,
    ) -> SidebarMenuItem {
        let (restore_id, menu_id, title, workspace) = (
            thread.id.clone(),
            thread.id.clone(),
            SharedString::from(thread.title.clone()),
            cx.weak_entity(),
        );
        let restore_workspace = workspace.clone();
        SidebarMenuItem::new(thread.title.clone())
            .suffix(move |_, cx| {
                let (id, workspace) = (restore_id.clone(), restore_workspace.clone());
                Button::new(SharedString::from(format!("restore-{id}")))
                    .ghost()
                    .xsmall()
                    .label(t(cx).restore)
                    .on_click(move |_, _, cx| {
                        dispatch(&workspace, command::unarchive_thread(id.clone()), cx)
                    })
            })
            .context_menu(move |menu, _, cx| {
                let t = t(cx);
                let (restore, delete) = (
                    (menu_id.clone(), workspace.clone()),
                    (menu_id.clone(), title.clone(), workspace.clone()),
                );
                menu.item(PopupMenuItem::new(t.restore).on_click(move |_, _, cx| {
                    dispatch(&restore.1, command::unarchive_thread(restore.0.clone()), cx)
                }))
                .separator()
                .item(
                    PopupMenuItem::new(t.delete_ellipsis).on_click(move |_, window, cx| {
                        delete_dialog(
                            delete.0.clone(),
                            delete.1.clone(),
                            delete.2.clone(),
                            window,
                            cx,
                        )
                    }),
                )
            })
    }

    /// Which shelves below the projects the sidebar lists: those the user
    /// opened, or every one while searching, since their threads stay
    /// searchable.
    /// Asks the server for the threads whose messages match the search, once
    /// typing pauses.
    pub(super) fn search_messages(&mut self, cx: &mut Context<Self>) {
        let Some(query) = search::server_query(&self.search.read(cx).value()) else {
            self.message_search = None;
            self._search_wait = None;
            return;
        };
        if self
            .message_search
            .as_ref()
            .is_some_and(|(searched, _)| *searched == query)
        {
            return;
        }
        self._search_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(search::DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| {
                if let Some(backend) = this.backend() {
                    backend.search_threads(query);
                }
            });
        }));
    }

    /// The threads to list for their messages under the current search.
    pub(super) fn found_in_messages(&self, query: &str) -> Vec<&ThreadShell> {
        match (&self.message_search, search::server_query(query)) {
            (Some((searched, matches)), Some(current)) if *searched == current => {
                search::message_matches(self.shell(), query, matches)
                    .into_iter()
                    .map(|(thread, _)| thread)
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn shelves_shown(&self, query: &str) -> Shelves {
        if query.trim().is_empty() {
            self.shelves
        } else {
            Shelves {
                snoozed: true,
                settled: true,
            }
        }
    }

    pub(super) fn thread_item(
        &self,
        thread: &ThreadShell,
        cx: &mut Context<Self>,
    ) -> SidebarMenuItem {
        let id = thread.id.clone();
        let (menu_id, title, workspace) = (
            thread.id.clone(),
            SharedString::from(thread.title.clone()),
            cx.weak_entity(),
        );
        let now = Timestamp::now();
        let pinned = thread.pinned_at.is_some();
        // Where the thread sits in the pinned list, and how long the list is.
        let (pin_index, pin_count) = if pinned {
            let list = self.shell().pinned_threads(now);
            let index = list.iter().position(|row| row.id == thread.id);
            (index, list.len())
        } else {
            (None, 0)
        };
        let can_move_up = pin_index.is_some_and(|index| index > 0);
        let can_move_down = pin_index.is_some_and(|index| index + 1 < pin_count);
        let settled = is_settled(thread);
        let regenerating = thread.title_regeneration.is_some()
            || self.regenerating.iter().any(|(id, _)| id == &thread.id);
        let snoozed = snooze::is_snoozed(thread, now);
        let snoozable = !snoozed && snooze::can_snooze(thread);
        let snooze_id = thread.id.clone();
        let snooze_workspace = cx.weak_entity();
        // The projects the thread can move to.
        let destinations: Vec<(ProjectId, SharedString)> = self
            .shell()
            .projects
            .iter()
            .filter(|project| project.id != thread.project_id)
            .map(|project| (project.id.clone(), project.title.clone().into()))
            .collect();
        let move_id = thread.id.clone();
        let move_workspace = cx.weak_entity();
        let item = SidebarMenuItem::new(thread.title.clone())
            .active(self.selected.as_ref() == Some(&thread.id))
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(id.clone()), cx)))
            .context_menu(move |menu, window, cx| {
                let t = t(cx);
                let action = |label: &'static str,
                              act: fn(
                    ThreadId,
                    SharedString,
                    WeakEntity<Workspace>,
                    &mut Window,
                    &mut App,
                )| {
                    let (id, title, workspace) =
                        (menu_id.clone(), title.clone(), workspace.clone());
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        act(id.clone(), title.clone(), workspace.clone(), window, cx)
                    })
                };
                let pin = if pinned {
                    action(t.unpin, |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::unpin_thread(id), cx)
                    })
                } else {
                    action(t.pin, |id, _, workspace, _, cx| {
                        let key = workspace
                            .upgrade()
                            .and_then(|this| pin_order::top_key(this.read(cx).shell()));
                        dispatch(&workspace, command::pin_thread(id, key), cx)
                    })
                };
                let settle = if settled {
                    action(t.unsettle, |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::unsettle_thread(id), cx)
                    })
                } else {
                    action(t.settle, |id, _, workspace, _, cx| {
                        // The workspace outlives its menus.
                        let _ = workspace.update(cx, |workspace, cx| workspace.settle(id, cx));
                    })
                };
                let wake = action(t.wake, |id, _, workspace, _, cx| {
                    dispatch(&workspace, command::wake_thread(id), cx)
                });
                let (snooze_id, snooze_workspace) = (snooze_id.clone(), snooze_workspace.clone());
                let move_up = action(t.move_up, |id, _, workspace, _, cx| {
                    move_pin(&workspace, id, true, cx)
                });
                let move_down = action(t.move_down, |id, _, workspace, _, cx| {
                    move_pin(&workspace, id, false, cx)
                });
                menu.when(!settled, |menu| menu.item(pin))
                    .when(can_move_up, |menu| menu.item(move_up))
                    .when(can_move_down, |menu| menu.item(move_down))
                    .item(settle)
                    .when(snoozed, |menu| menu.item(wake))
                    .when(snoozable, |menu| {
                        let presets = PopupMenu::build(window, cx, move |menu, _, cx| {
                            let now = jiff::ZonedDateTime::now();
                            snooze::presets(&now, l10n::locale(cx)).into_iter().fold(
                                menu,
                                |menu, preset| {
                                    let (id, workspace) =
                                        (snooze_id.clone(), snooze_workspace.clone());
                                    let label = if preset.when.is_empty() {
                                        preset.label
                                    } else {
                                        format!("{}  {}", preset.label, preset.when)
                                    };
                                    menu.item(PopupMenuItem::new(label).on_click(
                                        move |_, _, cx| {
                                            let until = preset.until.clone();
                                            dispatch(
                                                &workspace,
                                                command::snooze_thread(id.clone(), until),
                                                cx,
                                            )
                                        },
                                    ))
                                },
                            )
                        });
                        menu.item(PopupMenuItem::submenu(t.snooze, presets))
                    })
                    .when(!destinations.is_empty(), |menu| {
                        let (id, workspace, destinations) = (
                            move_id.clone(),
                            move_workspace.clone(),
                            destinations.clone(),
                        );
                        let projects = PopupMenu::build(window, cx, move |menu, _, _| {
                            destinations.iter().fold(menu, |menu, (project, title)| {
                                let (id, project, workspace) =
                                    (id.clone(), project.clone(), workspace.clone());
                                menu.item(PopupMenuItem::new(title.clone()).on_click(
                                    move |_, _, cx| {
                                        let (id, project) = (id.clone(), project.clone());
                                        // The workspace outlives its menus.
                                        let _ = workspace.update(cx, |this, cx| {
                                            this.move_thread(id, project, cx)
                                        });
                                    },
                                ))
                            })
                        });
                        menu.item(PopupMenuItem::submenu(t.move_to_project, projects))
                    })
                    .item(action(t.mark_unread, |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::mark_unread(id), cx)
                    }))
                    .item(action(t.rename, rename_thread_dialog))
                    .item(
                        action(t.regenerate_title, |id, _, workspace, _, cx| {
                            // The workspace outlives its menus.
                            let _ = workspace
                                .update(cx, |workspace, cx| workspace.regenerate_title(id, cx));
                        })
                        .disabled(regenerating),
                    )
                    .item(action(t.archive, |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::archive_thread(id), cx)
                    }))
                    .separator()
                    .item(action(t.delete_ellipsis, delete_dialog))
            });
        with_activity(item, thread)
    }

    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let groups = match &self.archive {
            Some(archive) => self.archived_groups(archive, cx),
            None => self.server_groups(cx),
        };
        let t = t(cx);
        let archive_label = if self.archive.is_some() {
            t.back_to_threads
        } else {
            t.archived_threads
        };

        Sidebar::new("threads")
            .collapsible(false)
            .header(
                SidebarHeader::new().child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .when(self.archive.is_some(), |this| {
                            this.child(Label::new(t.archived))
                        })
                        // The archive is short and has no search.
                        .when(self.archive.is_none(), |this| {
                            this.child(Input::new(&self.search).small().cleanable(true))
                        })
                        .when_some(self.sidebar_note(cx), |this, note| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(note),
                            )
                        }),
                ),
            )
            .children(groups)
            .footer(
                // A plain div wraps its text, so a long reason stays readable.
                SidebarFooter::new().child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            Button::new("archive-toggle")
                                .ghost()
                                .xsmall()
                                .label(archive_label)
                                .disabled(self.backend().is_none())
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_archive(cx))),
                        )
                        .child(self.status_text(cx))
                        .when(!self.servers.is_empty(), |this| {
                            let active = self
                                .server_names()
                                .into_iter()
                                .find(|(key, _)| self.servers.is_active(key));
                            let workspace = cx.weak_entity();
                            this.child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("add-server")
                                            .ghost()
                                            .xsmall()
                                            .label(t.add_server)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.add_server(window, cx)
                                            })),
                                    )
                                    .children(active.map(|(key, name)| {
                                        Button::new("remove-server")
                                            .ghost()
                                            .xsmall()
                                            .label(t.remove_server)
                                            .on_click(move |_, window, cx| {
                                                remove_server_dialog(
                                                    key.clone(),
                                                    name.clone().into(),
                                                    workspace.clone(),
                                                    window,
                                                    cx,
                                                )
                                            })
                                    })),
                            )
                        })
                        .when_some(self.undos.notice(), |this, (action, count)| {
                            this.child(
                                h_flex()
                                    .w_full()
                                    .gap_1()
                                    .justify_between()
                                    .child(div().min_w_0().child((t.undo_notice)(action, count)))
                                    .child(
                                        Button::new("undo-thread-action")
                                            .ghost()
                                            .xsmall()
                                            .label(t.undo_with_shortcut)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.undo_thread_action(cx)
                                            })),
                                    ),
                            )
                        })
                        .when_some(self.notice.clone(), |this, notice| {
                            this.child(div().text_color(cx.theme().muted_foreground).child(notice))
                                .child(
                                    Button::new("dismiss-notice")
                                        .ghost()
                                        .xsmall()
                                        .label(t.dismiss)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.notice = None;
                                            cx.notify();
                                        })),
                                )
                        })
                        .when_some(self.error.clone(), |this, error| {
                            this.child(
                                div()
                                    .text_color(cx.theme().danger)
                                    .child((t.could_not_do_that)(&error)),
                            )
                            .child(
                                Button::new("dismiss-error")
                                    .ghost()
                                    .xsmall()
                                    .label(t.dismiss)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.error = None;
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
            )
    }

    /// The archived threads under their projects. A project with none is left out.
    pub(super) fn archived_groups(
        &self,
        archive: &ArchivedShellSnapshot,
        cx: &mut Context<Self>,
    ) -> Vec<SidebarGroup<SidebarMenu>> {
        self.shell()
            .projects
            .iter()
            .filter_map(|project| {
                let threads = archive::threads(archive, &project.id);
                (!threads.is_empty()).then(|| {
                    SidebarGroup::new(project.title.clone()).child(
                        SidebarMenu::new().children(
                            threads
                                .into_iter()
                                .map(|thread| self.archived_item(thread, cx)),
                        ),
                    )
                })
            })
            .collect()
    }

    /// Every server's threads, in the order the servers were added. The
    /// active server's are listed in full, the others' by project only. With
    /// one server there is nothing to tell apart, so it goes unnamed.
    pub(super) fn server_groups(&self, cx: &mut Context<Self>) -> Vec<SidebarGroup<SidebarMenu>> {
        if self.servers.len() < 2 {
            return self.thread_groups(cx);
        }
        let mut groups = Vec::new();
        for (key, name) in self.server_names() {
            let Some(server) = self.servers.get(&key) else {
                continue;
            };
            let header = self.server_header(&key, &name, server, cx);
            if self.servers.is_active(&key) {
                groups.push(header.child(SidebarMenu::new()));
                groups.extend(self.thread_groups(cx));
            } else {
                groups.push(header.child(self.other_server_menu(&key, server, cx)));
            }
        }
        groups
    }

    /// A server's name over its threads, with how its connection is.
    fn server_header(
        &self,
        key: &ServerKey,
        name: &str,
        server: &Server,
        cx: &mut Context<Self>,
    ) -> SidebarGroup<SidebarMenu> {
        let color = status_color(server, cx);
        let (key, name, workspace) = (
            key.clone(),
            SharedString::from(name.to_owned()),
            cx.weak_entity(),
        );
        let menu_id = SharedString::from(format!("server-menu-{}", key.origin()));
        SidebarGroup::new(name.clone()).suffix(move |_, _| {
            let (key, name, workspace) = (key.clone(), name.clone(), workspace.clone());
            h_flex().gap_1().child(dot(color)).child(
                Button::new(menu_id.clone())
                    .ghost()
                    .xsmall()
                    .label("⋯")
                    .dropdown_menu(move |menu, _, cx| {
                        let (key, name, workspace) = (key.clone(), name.clone(), workspace.clone());
                        menu.item(PopupMenuItem::new(t(cx).remove_server).on_click(
                            move |_, window, cx| {
                                remove_server_dialog(
                                    key.clone(),
                                    name.clone(),
                                    workspace.clone(),
                                    window,
                                    cx,
                                )
                            },
                        ))
                    }),
            )
        })
    }

    /// The threads of a server other than the active one, by project.
    /// Opening one makes its server the active one.
    fn other_server_menu(
        &self,
        key: &ServerKey,
        server: &Server,
        cx: &mut Context<Self>,
    ) -> SidebarMenu {
        let query = self.search.read(cx).value();
        let now = Timestamp::now();
        let mut items: Vec<SidebarMenuItem> = Vec::new();
        if !matches!(server.status, ConnectionStatus::Connected) || !server.shell.synchronized {
            items.push(SidebarMenuItem::new(server_status(server, cx)).disable(true));
        }
        for project in &server.shell.projects {
            let threads: Vec<SidebarMenuItem> = server
                .shell
                .project_threads(&project.id, now)
                .into_iter()
                .filter(|thread| matches_query(&thread.title, &query))
                .map(|thread| {
                    let target = ServerThread::new(key.clone(), thread.id.clone());
                    let item = SidebarMenuItem::new(thread.title.clone()).on_click(
                        cx.listener(move |this, _, _, cx| this.select_on(target.clone(), cx)),
                    );
                    with_activity(item, thread)
                })
                .collect();
            // While searching, a project with no match is noise.
            if threads.is_empty() && !query.trim().is_empty() {
                continue;
            }
            let target = ServerProject::new(key.clone(), project.id.clone());
            let new_workspace = cx.weak_entity();
            let new_id = SharedString::from(format!("new-thread-{}-{}", key.origin(), project.id));
            items.push(
                SidebarMenuItem::new(project.title.clone())
                    .default_open(true)
                    .click_to_toggle(true)
                    .suffix(move |_, cx| {
                        let (target, workspace) = (target.clone(), new_workspace.clone());
                        Button::new(new_id.clone())
                            .ghost()
                            .xsmall()
                            .label("+")
                            .tooltip(t(cx).new_thread)
                            .on_click(move |_, _, cx| {
                                let target = target.clone();
                                // The workspace outlives its sidebar.
                                let _ =
                                    workspace.update(cx, |this, cx| this.new_thread_on(target, cx));
                            })
                    })
                    .children(threads),
            );
        }
        SidebarMenu::new().children(items)
    }

    pub(super) fn thread_groups(&self, cx: &mut Context<Self>) -> Vec<SidebarGroup<SidebarMenu>> {
        let t = t(cx);
        let query = self.search.read(cx).value();
        let pinned: Vec<_> = self
            .shell()
            .pinned_threads(Timestamp::now())
            .into_iter()
            .filter(|thread| matches_query(&thread.title, &query))
            .collect();
        let pinned = (!pinned.is_empty()).then(|| {
            SidebarGroup::new(t.pinned).child(
                SidebarMenu::new().children(
                    pinned
                        .into_iter()
                        .map(|thread| self.thread_item(thread, cx)),
                ),
            )
        });
        let now = Timestamp::now();
        let snoozed = self.shelf_group(
            "snoozed",
            t.snoozed,
            self.shell().snoozed_threads(now),
            &query,
            |shelves| &mut shelves.snoozed,
            cx,
        );
        let settled = self.shelf_group(
            "settled",
            t.settled,
            self.shell().settled_threads(now),
            &query,
            |shelves| &mut shelves.settled,
            cx,
        );
        let found = self.found_in_messages(&query);
        let found = (!found.is_empty()).then(|| {
            SidebarGroup::new(t.in_messages).child(
                SidebarMenu::new()
                    .children(found.into_iter().map(|thread| self.thread_item(thread, cx))),
            )
        });
        pinned
            .into_iter()
            .chain(self.project_groups(cx))
            .chain(snoozed)
            .chain(settled)
            .chain(found)
            .collect()
    }

    /// A shelf below the projects, such as the settled threads. Its threads
    /// stay out of the way until the user opens it, or a search matches them.
    pub(super) fn shelf_group(
        &self,
        key: &str,
        name: &str,
        threads: Vec<&ThreadShell>,
        query: &str,
        open: fn(&mut Shelves) -> &mut bool,
        cx: &mut Context<Self>,
    ) -> Option<SidebarGroup<SidebarMenu>> {
        let threads: Vec<_> = threads
            .into_iter()
            .filter(|thread| matches_query(&thread.title, query))
            .collect();
        if threads.is_empty() {
            return None;
        }
        let searching = !query.trim().is_empty();
        let shown = *open(&mut self.shelves_shown(query));
        let count = threads.len();
        let workspace = cx.weak_entity();
        let toggle = SharedString::from(format!("toggle-{key}"));
        let mut group = SidebarGroup::new(format!("{name} ({count})"));
        // While searching, matches always show, so there is nothing to toggle.
        if !searching {
            group = group.suffix(move |_, cx| {
                let workspace = workspace.clone();
                let t = t(cx);
                Button::new(toggle.clone())
                    .ghost()
                    .xsmall()
                    .label(if shown { t.hide } else { t.show })
                    .on_click(move |_, _, cx| {
                        // The workspace outlives its sidebar.
                        let _ = workspace.update(cx, |this, cx| {
                            let open = open(&mut this.shelves);
                            *open = !*open;
                            cx.notify();
                        });
                    })
            });
        }
        let items: Vec<_> = if shown {
            threads
                .into_iter()
                .map(|thread| self.thread_item(thread, cx))
                .collect()
        } else {
            Vec::new()
        };
        Some(group.child(SidebarMenu::new().children(items)))
    }

    pub(super) fn project_groups(&self, cx: &mut Context<Self>) -> Vec<SidebarGroup<SidebarMenu>> {
        let query = self.search.read(cx).value();
        self.shell()
            .projects
            .iter()
            .filter_map(|project| {
                let threads: Vec<_> = self
                    .shell()
                    .listed_threads(&project.id, Timestamp::now())
                    .into_iter()
                    .filter(|thread| matches_query(&thread.title, &query))
                    .collect();
                // While searching, a project with no match is noise.
                if threads.is_empty() && !query.trim().is_empty() {
                    return None;
                }
                let id = project.id.clone();
                let title = SharedString::from(project.title.clone());
                let workspace = cx.weak_entity();
                let group = SidebarGroup::new(project.title.clone())
                    .suffix(move |_, cx| {
                        let t = t(cx);
                        let (new_id, new_workspace) = (id.clone(), workspace.clone());
                        let (menu_id, menu_title, menu_workspace) =
                            (id.clone(), title.clone(), workspace.clone());
                        h_flex()
                            .child(
                                Button::new(SharedString::from(format!("project-menu-{id}")))
                                    .ghost()
                                    .xsmall()
                                    .label("⋯")
                                    .dropdown_menu(move |menu, _, cx| {
                                        let t = super::t(cx);
                                        let action = |label: &'static str,
                                                      act: fn(
                                            ProjectId,
                                            SharedString,
                                            WeakEntity<Workspace>,
                                            &mut Window,
                                            &mut App,
                                        )| {
                                            let (id, title, workspace) = (
                                                menu_id.clone(),
                                                menu_title.clone(),
                                                menu_workspace.clone(),
                                            );
                                            PopupMenuItem::new(label).on_click(
                                                move |_, window, cx| {
                                                    act(
                                                        id.clone(),
                                                        title.clone(),
                                                        workspace.clone(),
                                                        window,
                                                        cx,
                                                    )
                                                },
                                            )
                                        };
                                        menu.item(action(t.rename, rename_project_dialog))
                                            .separator()
                                            .item(action(t.remove_ellipsis, remove_project_dialog))
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("new-thread-{id}")))
                                    .ghost()
                                    .xsmall()
                                    .label("+")
                                    .tooltip(t.new_thread)
                                    .on_click(move |_, _, cx| {
                                        let id = new_id.clone();
                                        // The workspace outlives its sidebar.
                                        let _ = new_workspace
                                            .update(cx, |this, cx| this.new_thread(id, cx));
                                    }),
                            )
                    })
                    .child(
                        SidebarMenu::new().children(
                            threads
                                .into_iter()
                                .map(|thread| self.thread_item(thread, cx)),
                        ),
                    );
                Some(group)
            })
            .collect()
    }
}

/// `item` with a mark of what its thread is doing, if anything.
fn with_activity(item: SidebarMenuItem, thread: &ThreadShell) -> SidebarMenuItem {
    match ThreadActivity::from(thread) {
        ThreadActivity::Working => item.suffix(|_, _| Spinner::new()),
        ThreadActivity::NeedsUser => item.suffix(|_, cx| dot(cx.theme().warning)),
        ThreadActivity::Failed => item.suffix(|_, cx| dot(cx.theme().danger)),
        ThreadActivity::Unread => item.suffix(|_, cx| dot(cx.theme().info)),
        ThreadActivity::Quiet => item,
    }
}

fn move_pin(workspace: &WeakEntity<Workspace>, thread: ThreadId, up: bool, cx: &mut App) {
    // The workspace outlives its menus.
    let _ = workspace.update(cx, |workspace, cx| workspace.move_pin(&thread, up, cx));
}
