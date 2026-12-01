//! What the devices feature asks of the server and hears from it, on the
//! backend's call and subscribe: the device calls, the device state, and
//! the device a thread shows, followed through the hub.

use tern_backend::{Backend, Events};
use tern_core::{Endpoint, RpcError};
use tern_protocol::device::{
    DEVICE_CLOSE, DEVICE_CONFIGURE, DEVICE_LIST, DEVICE_OPEN, DEVICE_SHUTDOWN, DeviceCloseInput,
    DeviceConfigureInput, DeviceError, DeviceListInput, DeviceOpenInput, DevicePlatform,
    DeviceServiceState, DeviceShutdownInput, SUBSCRIBE_DEVICE_STATE,
};

use crate::device::ScreenConfig;

/// What the devices feature hears from the backend, as its
/// [`tern_backend::Event::Feature`].
#[derive(Debug)]
pub enum DeviceEvent {
    /// The server's devices and which thread has which open.
    State(DeviceServiceState),
    /// How the followed device's screen is set up now. Only the macOS
    /// device stream sends it.
    Screen(String, ScreenConfig),
    /// Why the followed device's video is not coming.
    Status(String, String),
    /// A picture of the followed device, upright.
    #[cfg(target_os = "macos")]
    Frame(String, crate::device_video::Frame),
}

/// A device the backend follows through the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub device: String,
    pub platform: DevicePlatform,
}

/// A device call. The state after it arrives as [`DeviceEvent::State`].
#[derive(Debug)]
pub enum DeviceCall {
    Configure(DeviceConfigureInput),
    List(DeviceListInput),
    Open(DeviceOpenInput),
    Close(DeviceCloseInput),
    Shutdown(DeviceShutdownInput),
}

/// Why a device call failed: one of the server's device errors, or another
/// failure in its words.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceCallError {
    Device(DeviceError),
    Other(String),
}

impl From<RpcError> for DeviceCallError {
    fn from(error: RpcError) -> Self {
        match &error {
            RpcError::Failed(value) => serde_json::from_value(value.clone())
                .map(DeviceCallError::Device)
                .unwrap_or_else(|_| DeviceCallError::Other(error.to_string())),
            _ => DeviceCallError::Other(error.to_string()),
        }
    }
}

/// Follows the server's devices on every connection. Each state arrives as
/// [`DeviceEvent::State`]. A server without devices refuses the stream;
/// nothing else depends on it.
pub fn follow_state(backend: &Backend) {
    backend.subscribe(
        SUBSCRIBE_DEVICE_STATE,
        serde_json::json!({}),
        |state: DeviceServiceState, watched: &mut Watched, events| {
            if let Some(base) = &state.hub_base_path {
                watched.hub_base_path = base.clone();
            }
            events.send(DeviceEvent::State(state));
        },
    );
}

/// Asks the server to set up, list, open, close or turn off devices. The
/// call is sent at once; the answer says whether the server did it.
pub fn call(
    backend: &Backend,
    call: DeviceCall,
) -> impl Future<Output = Result<(), DeviceCallError>> + use<> {
    let answer = match call {
        DeviceCall::Configure(input) => {
            backend.call::<_, serde_json::Value>(DEVICE_CONFIGURE, input)
        }
        DeviceCall::List(input) => backend.call(DEVICE_LIST, input),
        DeviceCall::Open(input) => backend.call(DEVICE_OPEN, input),
        DeviceCall::Close(input) => backend.call(DEVICE_CLOSE, input),
        DeviceCall::Shutdown(input) => backend.call(DEVICE_SHUTDOWN, input),
    };
    async move {
        match answer.await {
            Ok(result) => result.map(drop).map_err(DeviceCallError::from),
            Err(_) => Err(DeviceCallError::Other("the connection closed".into())),
        }
    }
}

/// Follows `device` through the hub, in place of any other, or stops
/// following. Its pictures arrive as [`DeviceEvent::Frame`] and its screen
/// changes as [`DeviceEvent::Screen`].
pub fn watch(backend: &Backend, device: Option<Watch>) {
    backend.with(move |watched: &mut Watched, endpoint, events| {
        watched.watch(endpoint, device, events);
    });
}

/// Sends input, such as a touch, to the followed device.
pub fn send_input(backend: &Backend, message: Vec<u8>) {
    backend.with(move |watched: &mut Watched, _, _| watched.send(message));
}

/// The device being followed, kept on the backend's thread across
/// connections like the open thread.
struct Watched {
    // Only the macOS device stream reads it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    hub_base_path: String,
    id: Option<Watch>,
    #[cfg(target_os = "macos")]
    stream: Option<crate::device_stream::DeviceStream>,
}

impl Default for Watched {
    fn default() -> Self {
        Self {
            hub_base_path: "/api/device-hub".into(),
            id: None,
            #[cfg(target_os = "macos")]
            stream: None,
        }
    }
}

impl Watched {
    fn watch(&mut self, endpoint: &Endpoint, id: Option<Watch>, events: &Events) {
        if self.id == id {
            return;
        }
        self.id = id.clone();
        #[cfg(target_os = "macos")]
        {
            // Dropping the old stream stops it before the new one starts.
            self.stream = None;
            self.stream = id.map(|watch| {
                crate::device_stream::DeviceStream::start(
                    endpoint,
                    &self.hub_base_path,
                    watch.device,
                    watch.platform,
                    events.clone(),
                )
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (endpoint, events);
    }

    fn send(&self, message: Vec<u8>) {
        #[cfg(target_os = "macos")]
        if let Some(stream) = &self.stream {
            stream.send(message);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = message;
    }
}
