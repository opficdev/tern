//! Follows one device through the server's hub: its video on a thread of its
//! own, and its helper socket for screen changes and input.

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tern_client::Endpoint;
use tern_client::device::{
    AvccChunk, AvccDemuxer, HelperMessage, HubUrls, hub_urls, read_helper_message,
};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;

use crate::backend::Event;
use crate::device_video::{Decoder, Rotator};

const RETRY_DELAY: Duration = Duration::from_secs(1);

/// A device being followed. Dropping it stops both halves.
pub struct DeviceStream {
    stop: Arc<AtomicBool>,
    input: mpsc::UnboundedSender<Vec<u8>>,
    helper: tokio::task::JoinHandle<()>,
}

impl Drop for DeviceStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.helper.abort();
    }
}

impl DeviceStream {
    /// Starts following `device`. Call from within a Tokio runtime.
    pub fn start(
        endpoint: &Endpoint,
        base_path: &str,
        device: String,
        events: mpsc::UnboundedSender<Event>,
    ) -> Self {
        let urls = hub_urls(&endpoint.origin, base_path, &device);
        let token = endpoint.bearer_token.clone();
        let stop = Arc::new(AtomicBool::new(false));
        // How far to turn frames, kept current by the helper socket.
        let rotation = Arc::new(AtomicI32::new(0));
        {
            let (urls, token, stop, rotation, events, device) = (
                urls.clone(),
                token.clone(),
                stop.clone(),
                rotation.clone(),
                events.clone(),
                device.clone(),
            );
            std::thread::spawn(move || video(&urls, &token, &stop, &rotation, &events, &device));
        }
        let (input, inputs) = mpsc::unbounded_channel();
        let helper = tokio::spawn(helper(urls, token, rotation, events, device, inputs));
        Self {
            stop,
            input,
            helper,
        }
    }

    /// Sends a helper message, such as a touch.
    pub fn send(&self, message: Vec<u8>) {
        let _ = self.input.send(message);
    }
}

/// Reads the video until stopped, reconnecting when the stream ends.
fn video(
    urls: &HubUrls,
    token: &str,
    stop: &AtomicBool,
    rotation: &AtomicI32,
    events: &mpsc::UnboundedSender<Event>,
    device: &str,
) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let mut rotator = Rotator::new();
    while !stop.load(Ordering::Relaxed) {
        let response = agent
            .get(&urls.video)
            .header("authorization", &format!("Bearer {token}"))
            .call();
        let mut response = match response {
            Ok(response) if response.status().is_success() => response,
            Ok(response) => {
                let _ = events.send(Event::DeviceStatus(
                    device.to_owned(),
                    format!("The device stream answered {}.", response.status()),
                ));
                std::thread::sleep(RETRY_DELAY);
                continue;
            }
            Err(error) => {
                let _ = events.send(Event::DeviceStatus(device.to_owned(), error.to_string()));
                std::thread::sleep(RETRY_DELAY);
                continue;
            }
        };
        let mut body = response.body_mut().as_reader();
        let mut demuxer = AvccDemuxer::default();
        let mut decoder: Option<Decoder> = None;
        let mut buffer = vec![0; 64 * 1024];
        while !stop.load(Ordering::Relaxed) {
            let read = match body.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            for chunk in demuxer.push(&buffer[..read]) {
                match chunk {
                    AvccChunk::Description(avcc) => decoder = Decoder::new(&avcc),
                    AvccChunk::Keyframe(frame) | AvccChunk::Delta(frame) => {
                        let Some(decoded) = decoder.as_mut().and_then(|d| d.decode(&frame)) else {
                            continue;
                        };
                        let degrees = rotation.load(Ordering::Relaxed);
                        let shown = match rotator.as_mut() {
                            Some(rotator) => rotator.rotate(&decoded, degrees),
                            None => Some(decoded),
                        };
                        if let Some(shown) = shown {
                            let _ = events.send(Event::DeviceFrame(device.to_owned(), shown));
                        }
                    }
                    AvccChunk::End(_) => return,
                    AvccChunk::Seed(_) => {}
                }
            }
        }
        std::thread::sleep(RETRY_DELAY);
    }
}

/// Keeps the helper socket open: screen changes in, input out.
async fn helper(
    urls: HubUrls,
    token: String,
    rotation: Arc<AtomicI32>,
    events: mpsc::UnboundedSender<Event>,
    device: String,
    mut inputs: mpsc::UnboundedReceiver<Vec<u8>>,
) {
    loop {
        let Ok(mut request) = urls.helper.as_str().into_client_request() else {
            return;
        };
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            request.headers_mut().insert(AUTHORIZATION, value);
        }
        let socket = match tokio_tungstenite::connect_async(request).await {
            Ok((socket, _)) => socket,
            Err(_) => {
                tokio::time::sleep(RETRY_DELAY).await;
                continue;
            }
        };
        let (mut sink, mut stream) = socket.split();
        loop {
            tokio::select! {
                message = stream.next() => match message {
                    Some(Ok(Message::Binary(bytes))) => match read_helper_message(&bytes) {
                        HelperMessage::Screen(screen) => {
                            rotation.store(screen.rotation(), Ordering::Relaxed);
                            let _ = events.send(Event::DeviceScreen(device.clone(), screen));
                        }
                        HelperMessage::InputAdmitted | HelperMessage::Other => {}
                    },
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                },
                Some(input) = inputs.recv() => {
                    if sink.send(Message::Binary(input.into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}
