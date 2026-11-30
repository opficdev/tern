//! Pairing with a server from the connect form.

use super::*;

impl Workspace {
    /// Pairs with the server the connect form names, saves it, and connects.
    pub(super) fn pair(&mut self, cx: &mut Context<Self>) {
        if self.pairing {
            return;
        }
        let server = self.pair_server.read(cx).value();
        let code = self.pair_code.read(cx).value();
        let target = match pairing::parse(&server, &code) {
            Ok(target) => target,
            Err(error) => {
                self.pair_error = Some(error.to_string().into());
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
        cx.spawn(async move |this, cx| {
            let result = paired.await;
            let _ = this.update(cx, |this, cx| {
                this.pairing = false;
                match result {
                    Ok(endpoint) => {
                        if let Err(error) = saved::save(&endpoint) {
                            this.pair_error =
                                Some(format!("Connected, but could not save it: {error}").into());
                        }
                        this.connect(endpoint, cx);
                    }
                    Err(error) => this.pair_error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets the saved server and shows the connect form.
    pub(super) fn forget_server(&mut self, cx: &mut Context<Self>) {
        saved::forget();
        self.disconnect(cx);
    }

    pub(super) fn render_connect(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w(px(420.))
            .gap_3()
            .child(div().text_lg().child("Connect to a server"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Run `t3 pair` on the machine the server runs on, then paste the pairing link it prints. A server address and a code work too."),
            )
            .child(Input::new(&self.pair_code))
            .child(Input::new(&self.pair_server))
            .when_some(self.pair_error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(
                h_flex().justify_end().child(
                    Button::new("pair")
                        .primary()
                        .label(if self.pairing { "Connecting…" } else { "Connect" })
                        .disabled(self.pairing)
                        .on_click(cx.listener(|this, _, _, cx| this.pair(cx))),
                ),
            )
    }
}
