//! The glue that hands the servers views the workspace: the connect form,
//! this Mac's server, and the servers it follows.

use tern_connections_view::host::Host;

use super::*;

impl Host for Workspace {
    fn connect_form(&self) -> &ConnectForm {
        &self.connect_form
    }

    fn connect_form_mut(&mut self) -> &mut ConnectForm {
        &mut self.connect_form
    }

    fn local(&self) -> &LocalState {
        &self.local
    }

    fn local_mut(&mut self) -> &mut LocalState {
        &mut self.local
    }

    fn following_any(&self) -> bool {
        !self.servers.is_empty()
    }

    fn follows(&self, key: &ServerKey) -> bool {
        self.servers.contains(key)
    }

    fn show_notice(&mut self, notice: SharedString) {
        self.notice = Some(notice);
    }

    fn connect(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        Workspace::connect(self, endpoint, cx);
    }

    fn follow(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        Workspace::follow(self, endpoint, cx);
    }

    fn drop_server(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        Workspace::drop_server(self, key, cx);
    }
}
