//! The connect form, with a server found on this Mac, without a server:
//! `cargo run -p tern-connections-view --example connect`. The found server is
//! not there, so connecting to it fails and says so.

use std::collections::BTreeSet;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_connections::servers::ServerKey;
use tern_connections_view::connect::{ConnectForm, render_connect};
use tern_connections_view::host::Host;
use tern_connections_view::local::LocalState;
use tern_connections_view::prefs::Prefs;
use tern_core::Endpoint;
use tern_ui::text;

/// The window's content: the form, as it fills the window while there is no
/// server.
struct Example {
    form: ConnectForm,
    local: LocalState,
}

impl Host for Example {
    fn connect_form(&self) -> &ConnectForm {
        &self.form
    }

    fn connect_form_mut(&mut self) -> &mut ConnectForm {
        &mut self.form
    }

    fn local(&self) -> &LocalState {
        &self.local
    }

    fn local_mut(&mut self) -> &mut LocalState {
        &mut self.local
    }

    fn following_any(&self) -> bool {
        false
    }

    fn follows(&self, _: &ServerKey) -> bool {
        false
    }

    fn show_notice(&mut self, notice: SharedString) {
        self.form.error = Some(notice);
    }

    fn connect(&mut self, _: Endpoint, _: &mut Context<Self>) {}

    fn follow(&mut self, _: Endpoint, _: &mut Context<Self>) {}

    fn drop_server(&mut self, _: &ServerKey, _: &mut Context<Self>) {}
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(render_connect(self, cx))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(Prefs {
                t3_cli: None,
                local_auto_connect: true,
                local_auto_start: None,
                local_keep_running: false,
                local_port: None,
                via_tern_server: true,
                // tern's own server keeps its data in tern's real folder.
                own_server: false,
                node_path: None,
                dismissed_local: BTreeSet::new(),
                save_t3_cli: |_, _| {},
                save_local_auto_start: |_, _| {},
                save_local_port: |_, _| {},
                save_local_dismissed: |_, _, _| {},
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(640.), px(480.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let locale = text::locale(cx);
                cx.new(|cx| Example {
                    form: ConnectForm::new(locale, window, cx),
                    local: LocalState::found(tern_connections::testing::local_look()),
                })
            })
            .expect("failed to open the example window");
            cx.activate(true);
        });
}
