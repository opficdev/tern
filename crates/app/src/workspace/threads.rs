//! Actions on threads: starting, opening, moving, and the device a thread has open.

use super::*;

impl Workspace {
    /// Asks for a folder on this Mac and adds it as a project.
    ///
    /// The server works in the folder, so this fits a server on this Mac.
    /// Picking a folder on a remote server needs its file browser, which tern
    /// does not have yet.
    pub(super) fn pick_project(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let added = paths
                    .first()
                    .and_then(|folder| project::add(folder))
                    .zip(this.backend.as_ref());
                if let Some((mutation, backend)) = added {
                    backend.mutate_project(mutation);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the thread `step` places from the selected one in the sidebar.
    pub(super) fn step_thread(&mut self, step: isize, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let shown = self.shelves_shown(&query);
        if let Some(thread) = self.shell.step_thread(
            self.selected.as_ref(),
            step,
            &query,
            shown,
            Timestamp::now(),
        ) {
            self.select(Some(thread), cx);
        }
    }

    /// Asks the server for a title that fits `thread`'s conversation.
    pub(super) fn regenerate_title(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        let busy = self
            .shell
            .threads
            .iter()
            .any(|row| row.id == thread && row.title_regeneration.is_some());
        if busy || self.regenerating.iter().any(|(id, _)| id == &thread) {
            return;
        }
        self.error = None;
        self.notice = None;
        let (request, command) = title::regenerate(thread.clone());
        backend.dispatch(command);
        self.regenerating.push((thread, request));
        cx.notify();
    }

    /// Tells how the title generations that ended went.
    pub(super) fn settle_regenerations(&mut self) {
        let shell = &self.shell;
        let mut ended = Vec::new();
        self.regenerating.retain(|(thread, request)| {
            let Some(row) = shell.threads.iter().find(|row| &row.id == thread) else {
                // A thread deleted meanwhile has no title to tell of.
                return false;
            };
            match title::outcome(row, request) {
                Some(outcome) => {
                    ended.push(outcome);
                    false
                }
                None => true,
            }
        });
        for outcome in ended {
            match outcome {
                Outcome::Renamed => {}
                Outcome::Kept => {
                    self.notice = Some("Title kept: the current one already fits.".into())
                }
                Outcome::Failed(reason) => {
                    self.error = Some(format!("Could not regenerate the title: {reason}").into())
                }
            }
        }
    }

    /// Opens the thread at `index` of the sidebar's list.
    pub(super) fn jump_to_thread(&mut self, index: usize, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let shown = self.shelves_shown(&query);
        let thread = self
            .shell
            .sidebar_order(&query, shown, Timestamp::now())
            .get(index)
            .map(|thread| thread.id.clone());
        if thread.is_some() {
            self.select(thread, cx);
        }
    }

    /// Settles the thread on screen, or unsettles it when it is settled.
    pub(super) fn toggle_settle(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.selected_thread() else {
            return;
        };
        let id = thread.id.clone();
        if is_settled(thread) {
            if let Some(backend) = &self.backend {
                self.error = None;
                backend.dispatch(command::unsettle_thread(id));
            }
        } else {
            self.settle(id, cx);
        }
    }

    /// Settles `thread`. When it is on screen, opens the next thread still
    /// open, or a new thread in its project when there is none.
    pub(super) fn settle(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        self.error = None;
        backend.dispatch(command::settle_thread(thread.clone()));
        if self.selected.as_ref() == Some(&thread) {
            let query = self.search.read(cx).value();
            let shown = self.shelves_shown(&query);
            let project = self.selected_thread().map(|row| row.project_id.clone());
            match self
                .shell
                .after_settling(&thread, &query, shown, Timestamp::now())
            {
                Some(next) => self.select(Some(next), cx),
                None => {
                    if let Some(project) = project {
                        self.new_thread(project, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    /// Opens a new thread in the project on screen: the new thread's, the
    /// selected thread's, or else the first.
    pub(super) fn new_thread_here(&mut self, cx: &mut Context<Self>) {
        let project = self
            .draft
            .clone()
            .or_else(|| {
                self.selected_thread()
                    .map(|thread| thread.project_id.clone())
            })
            .or_else(|| {
                self.shell
                    .projects
                    .first()
                    .map(|project| project.id.clone())
            });
        if let Some(project) = project {
            self.new_thread(project, cx);
        }
    }

    /// Shows an empty thread in `project` that its first message starts.
    pub(super) fn new_thread(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(title) = self
            .shell
            .projects
            .iter()
            .find(|candidate| candidate.id == project)
            .map(|project| project.title.clone())
        else {
            return;
        };
        self.select(None, cx);
        self.draft = Some(project);
        self.draft_overrides = new_thread::Overrides::default();
        self.thread_view
            .update(cx, |view, cx| view.start_draft(title.into(), cx));
        cx.notify();
    }

    pub(super) fn start_thread(
        &mut self,
        text: &str,
        images: Vec<Attachment>,
        cx: &mut Context<Self>,
    ) {
        let (Some(project), Some(backend)) = (self.draft.clone(), &self.backend) else {
            return;
        };
        let has_images = !images.is_empty();
        match new_thread::launch(
            &self.shell,
            project,
            &self.draft_overrides,
            text,
            has_images,
        ) {
            Some(launch) => backend.launch(launch, images),
            None => self.thread_view.update(cx, |view, cx| {
                view.command_failed(
                    "no thread on this server names a model to start with yet".into(),
                    cx,
                )
            }),
        }
    }

    /// Forks `thread` at the end of `run` and opens the new thread once the
    /// shell lists it.
    pub(super) fn fork(&mut self, thread: ThreadId, run: RunId, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        let title = self
            .shell
            .threads
            .iter()
            .find(|row| row.id == thread)
            .map_or("", |row| row.title.as_str());
        let (target, fork) = command::fork_thread(thread, run, title);
        backend.dispatch(fork);
        self.launched = Some(target);
        self.open_launched(cx);
    }

    /// Opens the thread the server started, once the shell lists it.
    pub(super) fn open_launched(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.launched else {
            return;
        };
        if self.shell.threads.iter().any(|row| &row.id == thread) {
            let thread = self.launched.take();
            self.select(thread, cx);
        }
    }

    /// Pins the thread on screen, or unpins it.
    pub(super) fn toggle_pin(&self) {
        let (Some(thread), Some(backend)) = (self.selected_thread(), &self.backend) else {
            return;
        };
        let id = thread.id.clone();
        backend.dispatch(if thread.pinned_at.is_some() {
            command::unpin_thread(id)
        } else {
            command::pin_thread(id, pin_order::top_key(&self.shell))
        });
    }

    /// Moves pinned `thread` one place up or down the pinned list.
    pub(super) fn move_pin(&mut self, thread: &ThreadId, up: bool, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        self.error = None;
        for (id, key) in pin_order::move_in(&self.shell, thread, up, Timestamp::now()) {
            backend.dispatch(command::reorder_pin(id, key));
        }
        cx.notify();
    }

    /// Moves `thread` to `project`: as it is when it already works in the
    /// project's folder, else by a new thread there that reads it.
    pub(super) fn move_thread(
        &mut self,
        thread: ThreadId,
        project: ProjectId,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = &self.backend else {
            return;
        };
        self.error = None;
        match relocate::move_thread(&self.shell, &thread, &project, self.environment.as_deref()) {
            Some(Move::Adopt(adopt)) => backend.dispatch(adopt),
            Some(Move::ContinueIn(launch)) => {
                self.moving_from = Some(thread);
                backend.launch(*launch, Vec::new());
            }
            None => {
                self.error = Some("This server did not say which machine it is, so the thread cannot be referenced from another project.".into());
            }
        }
        cx.notify();
    }

    /// The device panel, when it shows `device`.
    pub(super) fn device_panel(&self, device: &str) -> Option<Entity<DevicePanel>> {
        self.device
            .as_ref()
            .filter(|(shown, _, _)| shown == device)
            .map(|(_, panel, _)| panel.clone())
    }

    /// Shows the iOS device the selected thread has open, following it as the
    /// agent opens, closes or turns it, or hides the panel when there is none.
    pub(super) fn follow_device(&mut self, cx: &mut Context<Self>) {
        let session = self.selected.as_ref().and_then(|thread| {
            self.device_state
                .sessions
                .iter()
                .find(|session| &session.thread_id == thread && session.platform == "ios")
        });
        let wanted = session.map(|session| session.device_id.clone());
        let shown = self.device.as_ref().map(|(device, _, _)| device.clone());
        if wanted == shown {
            return;
        }
        if let Some(backend) = &self.backend {
            backend.watch_device(wanted.clone());
        }
        self.device = wanted.map(|device| {
            let name = self
                .device_state
                .devices
                .iter()
                .find(|row| row.id == device)
                .map(|row| row.name.clone())
                .unwrap_or_else(|| "Device".into());
            let panel = cx.new(|_| DevicePanel::new(name));
            let input = cx.subscribe(&panel, |this, _, DeviceInput(message), _| {
                if let Some(backend) = &this.backend {
                    backend.device_input(message.clone());
                }
            });
            (device, panel, input)
        });
        cx.notify();
    }
}
