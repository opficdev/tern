//! The device tab and its setup: listing the server's devices, opening one
//! for the thread on screen, and closing what the user opened.

use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::server::{self as device_server, DeviceCall, DeviceEvent, Watch};
use tern_devices::{self as devices, DeviceKey};
use tern_protocol::device::{DeviceCloseInput, DeviceServiceState};

use super::*;
use crate::device_list::{DeviceList, DeviceListEvent};
use crate::device_panel::ShowDevices;
use crate::device_setup::{DeviceSetup, SetupDone};

/// The width of the setup, as upstream's wizard (`max-w-xl`).
const SETUP_WIDTH: f32 = 576.;

impl Workspace {
    /// Applies what the server at `from` reported of its devices. Only the
    /// active server's followed device reaches its panel.
    pub(super) fn receive_device(
        &mut self,
        from: &ServerKey,
        active: bool,
        event: DeviceEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            DeviceEvent::State(state) => {
                let Some(server) = self.servers.get_mut(from) else {
                    return;
                };
                server.device_state = state;
                server.device_state_loaded = true;
                self.device_sessions_changed(from, cx);
                if active {
                    self.follow_device(cx);
                }
            }
            _ if !active => {}
            DeviceEvent::Screen(device, screen) => {
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_screen(screen, cx));
                }
            }
            DeviceEvent::Status(device, status) => {
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_status(status, cx));
                }
            }
            #[cfg(target_os = "macos")]
            DeviceEvent::Frame(device, frame) => {
                // Only the panel draws again, not the rest of the window.
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_frame(frame, cx));
                }
            }
        }
    }

    /// The active server's devices, once it sent them.
    fn loaded_device_state(&self) -> Option<&DeviceServiceState> {
        self.servers
            .active()
            .filter(|server| server.device_state_loaded)
            .map(|server| &server.device_state)
    }

    /// Shows the device tab, or hides it when it shows. A server whose
    /// devices are not set up opens the setup first.
    pub(super) fn toggle_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Device);
        if self.panel_tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
            return;
        }
        if self.loaded_device_state().is_some_and(devices::needs_setup) {
            self.open_device_setup(window, cx);
            return;
        }
        self.show_devices(cx);
    }

    /// Opens the device tab on the list, or on the device the thread shows.
    pub(super) fn show_devices(&mut self, cx: &mut Context<Self>) {
        if self.devices.is_none() {
            let list = cx.new(|_| DeviceList::new());
            let events = cx.subscribe(&list, |this, _, event, cx| match event {
                DeviceListEvent::Opened(thread, device) => {
                    this.user_devices
                        .retain(|(opened, key)| !(opened == thread && key == device));
                    this.user_devices.push((thread.clone(), device.clone()));
                    // The state with its session can come first, and float it.
                    this.unfloat_device(thread, &device.device_id);
                    if this.closed_device.as_ref() == Some(&device.device_id) {
                        this.closed_device = None;
                    }
                    this.follow_device(cx);
                }
            });
            self.devices = Some((list, events));
            self.sync_devices(cx);
        }
        if let Some((list, _)) = &self.devices {
            list.update(cx, |list, cx| list.probe(cx));
        }
        // A device floating over the conversation comes into the tab.
        if let (Some(thread), Some((device, _, _))) = (self.selected.clone(), &self.device) {
            let device = device.clone();
            self.unfloat_device(&thread, &device);
            self.sync_player(cx);
        }
        self.panel_tabs
            .open(PanelTab::Tool(ToolTab::Device), &prefs::get(cx).panel_tools);
        cx.notify();
    }

    /// Tells the list and the setup what the server has now.
    pub(super) fn sync_devices(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend().cloned();
        let state = self.loaded_device_state().cloned();
        let thread = self.selected.clone();
        if let Some((list, _)) = &self.devices {
            list.update(cx, |list, cx| list.set(backend, state.as_ref(), thread, cx));
        }
        if let (Some(setup), Some(state)) = (self.device_setup.upgrade(), state) {
            setup.update(cx, |setup, cx| setup.set_state(state, cx));
        }
    }

    /// Opens the setup of the active server's devices.
    pub(super) fn open_device_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(backend), Some(state)) =
            (self.backend().cloned(), self.loaded_device_state().cloned())
        else {
            return;
        };
        let setup = cx.new(|_| DeviceSetup::new(backend, state));
        setup.update(cx, |setup, cx| setup.probe(cx));
        cx.subscribe_in(&setup, window, |this, _, _: &SetupDone, window, cx| {
            window.close_dialog(cx);
            this.show_devices(cx);
        })
        .detach();
        self.device_setup = setup.downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let t = t(cx);
            let strings = t.devices;
            let footer = setup.read(cx).footer();
            let (back, next) = (setup.clone(), setup.clone());
            let leading = if footer.step == 0 {
                tern_ui::surfaces::dialog_cancel(t.cancel)
            } else {
                Button::new("device-setup-back")
                    .outline()
                    .label(strings.setup_back)
                    .disabled(!footer.back_enabled)
                    .on_click(move |_, _, cx| back.update(cx, |setup, cx| setup.back(cx)))
            };
            let last = footer.step + 1 == crate::device_setup::STEPS;
            let action = Button::new("device-setup-next")
                .primary()
                .label(match (last, footer.saving) {
                    (false, _) => strings.setup_continue,
                    (true, false) => strings.setup_done,
                    (true, true) => strings.saving,
                })
                .disabled(!footer.next_enabled)
                .on_click(move |_, _, cx| next.update(cx, |setup, cx| setup.next(cx)));
            tern_ui::surfaces::dialog(dialog, cx)
                .w(px(SETUP_WIDTH))
                .title(strings.setup_title)
                .child(setup.clone())
                .footer(DialogFooter::new().child(leading).child(action))
        });
    }

    /// Whether the user opened `device` on the thread on screen.
    pub(super) fn user_opened(&self, device: &str) -> bool {
        self.selected.as_ref().is_some_and(|thread| {
            self.user_devices
                .iter()
                .any(|(opened, key)| opened == thread && key.device_id == device)
        })
    }

    /// The device the user picked on the thread on screen, if any.
    fn picked_device(&self) -> Option<&DeviceKey> {
        let thread = self.selected.as_ref()?;
        self.user_devices
            .iter()
            .rev()
            .find(|(opened, _)| opened == thread)
            .map(|(_, key)| key)
    }

    /// Shows the device the selected thread has open, following it as the
    /// agent or the user opens, closes or turns it. Without one the tab
    /// shows the list while the user keeps it open, or goes.
    pub(super) fn follow_device(&mut self, cx: &mut Context<Self>) {
        self.sync_devices(cx);
        let session = self.selected.as_ref().and_then(|thread| {
            devices::shown_session(self.device_state(), thread, self.picked_device())
        });
        let wanted = session.map(|session| Watch {
            device: session.device_id.clone(),
            platform: session.platform,
        });
        // A device whose tab the user closed stays closed until the thread
        // opens another, or none.
        let wanted_id = wanted.as_ref().map(|watch| watch.device.clone());
        if self.closed_device.is_some() && self.closed_device != wanted_id {
            self.closed_device = None;
        }
        let wanted = wanted.filter(|watch| self.closed_device.as_ref() != Some(&watch.device));
        let shown = self.device.as_ref().map(|(device, _, _)| device.clone());
        if wanted.as_ref().map(|watch| &watch.device) == shown.as_ref() {
            self.show_device_tab(cx);
            return;
        }
        if let Some(backend) = self.backend() {
            device_server::watch(backend, wanted.clone());
        }
        self.device = wanted.map(|watch| {
            let device = watch.device.clone();
            let name = self
                .device_state()
                .devices
                .iter()
                .find(|row| row.id == device)
                .map(|row| row.name.clone())
                .unwrap_or_else(|| t(cx).device.into());
            let panel = cx.new(|cx| DevicePanel::new(name, device.clone(), watch.platform, cx));
            let input = cx.subscribe(&panel, |this, _, DeviceInput(message), _| {
                if let Some(backend) = this.backend() {
                    device_server::send_input(backend, message.clone());
                }
            });
            let float = cx.subscribe(&panel, |this, panel, _: &crate::place::Float, cx| {
                if let Some(source) = this.device_source(&panel) {
                    this.float(source, cx);
                }
            });
            let open = cx.subscribe(&panel, |this, panel, _: &crate::place::OpenWindow, cx| {
                if let Some(source) = this.device_source(&panel) {
                    this.toggle_window(source, cx);
                }
            });
            let list = cx.subscribe(&panel, |this, _, _: &ShowDevices, cx| {
                // The device stays open on the server, and the list offers
                // to open it again.
                this.closed_device = this.device.take().map(|(device, _, _)| device);
                if let Some(backend) = this.backend() {
                    device_server::watch(backend, None);
                }
                this.show_devices(cx);
                this.sync_player(cx);
            });
            (device, panel, [input, float, open, list])
        });
        self.show_device_tab(cx);
        self.sync_player(cx);
        cx.notify();
    }

    /// Lets go of the device tab. A device the user opened on the thread
    /// closes on the server, as closing it means; one the agent opened
    /// stays open there and closed here until the thread opens another.
    pub(super) fn let_go_of_devices(&mut self) {
        self.devices = None;
        let Some((device, _, _)) = self.device.take() else {
            return;
        };
        if let Some(backend) = self.backend() {
            device_server::watch(backend, None);
        }
        let opened = self.selected.as_ref().and_then(|thread| {
            let at = self
                .user_devices
                .iter()
                .position(|(opened, key)| opened == thread && key.device_id == device)?;
            Some(self.user_devices.remove(at))
        });
        match opened {
            Some((thread, key)) => {
                if let Some(backend) = self.backend() {
                    let input = DeviceCloseInput {
                        host_id: key.host_id,
                        thread_id: thread,
                        device_id: key.device_id,
                    };
                    // The session's end arrives with the next state.
                    drop(device_server::call(backend, DeviceCall::Close(input)));
                }
            }
            None => self.closed_device = Some(device),
        }
    }
}
