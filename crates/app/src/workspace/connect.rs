//! Pairing with a server from the connect form, and removing one.

use super::*;

impl Workspace {
    /// Pairs with the server the connect form names, saves it, and connects.
    pub(super) fn pair(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pairing {
            return;
        }
        let server = self.pair_server.read(cx).value();
        let code = self.pair_code.read(cx).value();
        let target = match pairing::parse(&server, &code) {
            Ok(target) => target,
            Err(error) => {
                self.pair_error = Some((t(cx).pairing_error)(&error).into());
                cx.notify();
                return;
            }
        };
        self.pairing = true;
        self.pair_error = None;
        cx.notify();
        let paired = cx
            .background_executor()
            .spawn(async move { pairing::pair(&target, "tern") });
        cx.spawn_in(window, async move |this, cx| {
            let result = paired.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pairing = false;
                match result {
                    Ok(endpoint) => {
                        if let Err(error) = saved::add(&endpoint) {
                            let error = (t(cx).connected_but_unsaved)(&error.to_string());
                            this.notice = Some(error.into());
                        }
                        // A pairing started in the dialog ends it.
                        if std::mem::take(&mut this.adding_server) && window.has_active_dialog(cx) {
                            window.close_dialog(cx);
                        }
                        this.pair_error = None;
                        for input in [&this.pair_server, &this.pair_code] {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        this.connect(endpoint, cx);
                    }
                    Err(error) => this.pair_error = Some((t(cx).pairing_error)(&error).into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the connect form in a dialog to pair with one more server.
    /// With no server yet, the form already fills the window.
    pub(super) fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pair_error = None;
        if self.servers.is_empty() {
            self.pair_code.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        self.adding_server = true;
        let workspace = cx.weak_entity();
        let focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            let Some(this) = workspace.upgrade() else {
                return dialog;
            };
            if focus.replace(false) {
                this.read(cx).pair_code.focus_handle(cx).focus(window, cx);
            }
            let pairing = this.read(cx).pairing;
            let fields = this.read(cx).connect_fields(cx);
            let t = t(cx);
            let pair = move |window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| this.pair(window, cx));
            };
            let on_button = pair.clone();
            crate::surfaces::dialog(dialog, cx)
                .w(px(460.))
                .title(t.add_server_heading)
                .child(fields)
                .on_ok(move |_, window, cx| {
                    pair(window, cx);
                    false
                })
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|button| button.label(t.cancel)))
                        .child(
                            Button::new("pair")
                                .primary()
                                .label(if pairing { t.connecting } else { t.connect })
                                .disabled(pairing)
                                .on_click(move |_, window, cx| on_button(window, cx)),
                        ),
                )
        });
        cx.notify();
    }

    /// Forgets the server at `key`, its token with it, and stops following
    /// it.
    pub(super) fn remove_server(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        saved::remove(key.origin());
        self.drop_server(key, cx);
    }

    /// The connect form's help, fields and error.
    fn connect_fields(&self, cx: &App) -> AnyElement {
        let (theme, t) = (cx.theme(), t(cx));
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t.connect_help),
            )
            .child(Input::new(&self.pair_code))
            .child(Input::new(&self.pair_server))
            .when_some(self.pair_error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .into_any_element()
    }

    /// The connect form that fills the window while there is no server.
    pub(super) fn render_connect(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        v_flex()
            .w(px(420.))
            .gap_3()
            .child(div().text_lg().child(t.connect_heading))
            .child(self.connect_fields(cx))
            .child(
                h_flex().justify_end().child(
                    Button::new("pair")
                        .primary()
                        .label(if self.pairing {
                            t.connecting
                        } else {
                            t.connect
                        })
                        .disabled(self.pairing)
                        .on_click(cx.listener(|this, _, window, cx| this.pair(window, cx))),
                ),
            )
    }
}
