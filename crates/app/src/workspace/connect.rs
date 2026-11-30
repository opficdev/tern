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
                        this.adding_server = false;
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

    /// Shows the connect form to pair with one more server.
    pub(super) fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.adding_server = true;
        self.pair_error = None;
        self.pair_code.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Forgets the server at `key`, its token with it, and stops following
    /// it.
    pub(super) fn remove_server(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        saved::remove(key.origin());
        self.drop_server(key, cx);
    }

    pub(super) fn render_connect(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, t) = (cx.theme(), t(cx));
        v_flex()
            .w(px(420.))
            .gap_3()
            .child(div().text_lg().child(if self.servers.is_empty() {
                t.connect_heading
            } else {
                t.add_server_heading
            }))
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
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    // Adding one more server can be called off.
                    .when(!self.servers.is_empty(), |this| {
                        this.child(Button::new("cancel-pair").ghost().label(t.cancel).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.adding_server = false;
                                this.pair_error = None;
                                cx.notify();
                            }),
                        ))
                    })
                    .child(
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
