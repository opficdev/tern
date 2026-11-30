//! A device screen from the hub: its video, which way it is turned, and the
//! input sent back.
//!
//! Ported from `upstream/packages/client-runtime/src/device/stream.ts`, for
//! iOS simulators, whose hub (serve-sim) serves H.264 in AVCC frames beside a
//! helper socket for screen changes and input.
//!
//! Upstream turns the picture by `orientation`, which is only the way the hub
//! itself last asked the device to face. When anything else turns the device,
//! such as the agent's `agent-device orientation`, `orientation` stays put and
//! upstream's picture does not follow. And an app that does not rotate, such
//! as the home screen, keeps drawing upright, so turning by `orientation`
//! turns it the wrong way. The hub also reports `screenOrientation`, the way
//! the screen is drawn whoever turned the device, and tern turns the picture
//! and maps touches by that.

use serde::Deserialize;
use serde_json::json;

/// One frame of the hub's AVCC stream: a length, a tag byte, and a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvccChunk {
    /// An `AVCDecoderConfigurationRecord` (avcC): the decoder settings for the
    /// frames that follow.
    Description(Vec<u8>),
    /// A frame that decodes alone: length-prefixed NAL units.
    Keyframe(Vec<u8>),
    /// A frame that needs the ones before it.
    Delta(Vec<u8>),
    /// A JPEG of the screen, to show before the video starts.
    Seed(Vec<u8>),
    /// The stream ended for good, such as when a device lease ended.
    End(Vec<u8>),
}

/// Splits the hub's AVCC stream into frames as its bytes arrive.
#[derive(Debug, Default)]
pub struct AvccDemuxer {
    buffer: Vec<u8>,
}

impl AvccDemuxer {
    /// Takes the next bytes and returns the frames they complete. A frame
    /// with a tag this client does not know is skipped.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<AvccChunk> {
        self.buffer.extend_from_slice(bytes);
        let mut chunks = Vec::new();
        let mut offset = 0;
        while self.buffer.len() - offset >= 4 {
            let length = u32::from_be_bytes(
                self.buffer[offset..offset + 4]
                    .try_into()
                    .expect("four bytes"),
            ) as usize;
            if self.buffer.len() - offset - 4 < length {
                break;
            }
            if length >= 1 {
                let payload = self.buffer[offset + 5..offset + 4 + length].to_vec();
                let chunk = match self.buffer[offset + 4] {
                    1 => Some(AvccChunk::Description(payload)),
                    2 => Some(AvccChunk::Keyframe(payload)),
                    3 => Some(AvccChunk::Delta(payload)),
                    4 => Some(AvccChunk::Seed(payload)),
                    7 => Some(AvccChunk::End(payload)),
                    _ => None,
                };
                chunks.extend(chunk);
            }
            offset += 4 + length;
        }
        self.buffer.drain(..offset);
        chunks
    }
}

/// What an avcC record tells a decoder: how many bytes prefix each NAL unit
/// in a frame, and the sequence and picture parameter sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderConfig {
    pub nal_length_size: u8,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

/// Reads an `AVCDecoderConfigurationRecord`, or `None` when it is cut short
/// or names no parameter sets.
pub fn decoder_config(avcc: &[u8]) -> Option<DecoderConfig> {
    let nal_length_size = (avcc.get(4)? & 0b11) + 1;
    let mut offset = 5;
    let sets = |count_mask: u8, offset: &mut usize| -> Option<Vec<Vec<u8>>> {
        let count = avcc.get(*offset)? & count_mask;
        *offset += 1;
        let mut sets = Vec::new();
        for _ in 0..count {
            let length =
                u16::from_be_bytes([*avcc.get(*offset)?, *avcc.get(*offset + 1)?]) as usize;
            *offset += 2;
            sets.push(avcc.get(*offset..*offset + length)?.to_vec());
            *offset += length;
        }
        Some(sets)
    };
    let sps = sets(0b1_1111, &mut offset)?;
    let pps = sets(0xff, &mut offset)?;
    (!sps.is_empty() && !pps.is_empty()).then_some(DecoderConfig {
        nal_length_size,
        sps,
        pps,
    })
}

/// Which way a device faces, or its screen is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    #[default]
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

impl Orientation {
    pub fn key(self) -> &'static str {
        match self {
            Orientation::Portrait => "portrait",
            Orientation::PortraitUpsideDown => "portrait_upside_down",
            Orientation::LandscapeLeft => "landscape_left",
            Orientation::LandscapeRight => "landscape_right",
        }
    }

    /// The next way to face when the user turns the device a quarter.
    pub fn turned(self) -> Self {
        match self {
            Orientation::Portrait => Orientation::LandscapeLeft,
            Orientation::LandscapeLeft => Orientation::PortraitUpsideDown,
            Orientation::PortraitUpsideDown => Orientation::LandscapeRight,
            Orientation::LandscapeRight => Orientation::Portrait,
        }
    }
}

/// What the helper socket says about the screen (tag `0x82`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenConfig {
    /// The size of the frames the hub sends, which stay as the panel is built
    /// whichever way the device faces.
    pub width: f32,
    pub height: f32,
    /// The way the device was asked to face.
    pub orientation: Orientation,
    /// The way the screen is drawn. Older hubs leave it out.
    #[serde(default)]
    pub screen_orientation: Option<Orientation>,
    #[serde(default)]
    pub input_unavailable: bool,
}

impl ScreenConfig {
    /// The way the picture is drawn: the screen's own way, else the device's.
    pub fn shown(&self) -> Orientation {
        self.screen_orientation.unwrap_or(self.orientation)
    }

    /// How far to turn the frames, in degrees clockwise, so the picture reads
    /// upright. The hub sends portrait frames whatever the screen does; a
    /// landscape frame is already upright.
    pub fn rotation(&self) -> i32 {
        if self.width > self.height {
            return 0;
        }
        match self.shown() {
            Orientation::Portrait => 0,
            Orientation::LandscapeLeft => 90,
            Orientation::LandscapeRight => -90,
            Orientation::PortraitUpsideDown => 180,
        }
    }

    /// The width over the height of the picture as it reads upright.
    pub fn aspect(&self) -> f32 {
        let (long, short) = (self.width.max(self.height), self.width.min(self.height));
        match self.rotation() {
            90 | -90 => long / short,
            _ => self.width / self.height,
        }
    }

    /// Where a touch at `(x, y)` on the upright picture, each from 0 to 1,
    /// lands on the frames the hub sends.
    pub fn frame_point(&self, x: f32, y: f32) -> (f32, f32) {
        match self.rotation() {
            90 => (y, 1. - x),
            -90 => (1. - y, x),
            180 => (1. - x, 1. - y),
            _ => (x, y),
        }
    }
}

/// What a helper socket message says, by its tag byte.
#[derive(Debug, Clone, PartialEq)]
pub enum HelperMessage {
    /// The hub takes input from this client now (`0x83`).
    InputAdmitted,
    Screen(ScreenConfig),
    /// Something this client does not act on.
    Other,
}

pub fn read_helper_message(bytes: &[u8]) -> HelperMessage {
    match bytes.split_first() {
        Some((0x83, _)) => HelperMessage::InputAdmitted,
        Some((0x82, json)) => serde_json::from_slice(json)
            .map(HelperMessage::Screen)
            .unwrap_or(HelperMessage::Other),
        _ => HelperMessage::Other,
    }
}

/// A stage of a touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Begin,
    Move,
    End,
}

fn tagged(tag: u8, payload: serde_json::Value) -> Vec<u8> {
    let mut message = vec![tag];
    message.extend(payload.to_string().into_bytes());
    message
}

/// The helper message for a touch at `(x, y)` on the upright picture.
pub fn touch_message(screen: &ScreenConfig, phase: TouchPhase, x: f32, y: f32) -> Vec<u8> {
    let (x, y) = screen.frame_point(x.clamp(0., 1.), y.clamp(0., 1.));
    let phase = match phase {
        TouchPhase::Begin => "begin",
        TouchPhase::Move => "move",
        TouchPhase::End => "end",
    };
    tagged(0x03, json!({ "type": phase, "x": x, "y": y }))
}

/// The helper message that turns the device to face `orientation`.
pub fn orientation_message(orientation: Orientation) -> Vec<u8> {
    tagged(0x07, json!({ "orientation": orientation.key() }))
}

/// The helper message that presses the Home button.
pub fn home_message() -> Vec<u8> {
    tagged(0x04, json!({ "button": "home" }))
}

/// The hub's addresses for an iOS device: its video and its helper socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubUrls {
    pub video: String,
    pub helper: String,
}

/// Where to reach `device` through the server at `origin`, which serves the
/// hub at `base_path`. The requests carry the session's bearer token, which
/// the server takes on the hub's routes as on its own; a browser, which
/// cannot set that header on a stream, mints a ticket instead.
pub fn hub_urls(origin: &str, base_path: &str, device: &str) -> HubUrls {
    let http = origin
        .replacen("ws://", "http://", 1)
        .replacen("wss://", "https://", 1);
    let http = format!(
        "{}{}/vendor/serve-sim",
        http.trim_end_matches('/'),
        base_path.trim_end_matches('/')
    );
    let ws = http
        .replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1);
    let device = encode(device);
    HubUrls {
        video: format!("{http}/helper/{device}/stream.avcc"),
        helper: format!("{ws}/helper/ws?device={device}"),
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
        bytes.push(tag);
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn frames_split_however_the_bytes_arrive() {
        let stream: Vec<u8> = [
            frame(4, b"jpeg"),
            frame(1, b"avcC"),
            frame(9, b"?"),
            frame(2, b"key"),
        ]
        .concat();
        let mut demuxer = AvccDemuxer::default();
        let mut chunks = Vec::new();
        for byte in &stream {
            chunks.extend(demuxer.push(std::slice::from_ref(byte)));
        }
        assert_eq!(
            chunks,
            [
                AvccChunk::Seed(b"jpeg".to_vec()),
                AvccChunk::Description(b"avcC".to_vec()),
                AvccChunk::Keyframe(b"key".to_vec()),
            ]
        );
        let mut whole = AvccDemuxer::default();
        assert_eq!(whole.push(&stream), chunks);
    }

    fn screen(orientation: Orientation, shown: Option<Orientation>) -> ScreenConfig {
        ScreenConfig {
            width: 1206.,
            height: 2622.,
            orientation,
            screen_orientation: shown,
            input_unavailable: false,
        }
    }

    #[test]
    fn the_picture_turns_the_way_the_screen_is_drawn() {
        use Orientation::*;
        // The home screen stays upright when the device turns.
        assert_eq!(screen(LandscapeLeft, Some(Portrait)).rotation(), 0);
        // An app that turns with the device draws sideways.
        assert_eq!(screen(LandscapeLeft, Some(LandscapeLeft)).rotation(), 90);
        assert_eq!(screen(LandscapeRight, Some(LandscapeRight)).rotation(), -90);
        // Turned by the agent's CLI: the hub's own request stays portrait.
        assert_eq!(screen(Portrait, Some(LandscapeRight)).rotation(), -90);
        // An older hub only says where the device faces.
        assert_eq!(screen(PortraitUpsideDown, None).rotation(), 180);
        // A landscape frame is upright as it is.
        let mut wide = screen(LandscapeLeft, Some(LandscapeLeft));
        (wide.width, wide.height) = (2622., 1206.);
        assert_eq!(wide.rotation(), 0);
    }

    #[test]
    fn a_sideways_picture_is_wider_than_tall() {
        use Orientation::*;
        assert!(screen(Portrait, Some(Portrait)).aspect() < 1.);
        let sideways = screen(LandscapeLeft, Some(LandscapeLeft)).aspect();
        assert!((sideways - 2622. / 1206.).abs() < 1e-4);
    }

    #[test]
    fn touches_land_where_they_show() {
        use Orientation::*;
        // Upright: as touched.
        assert_eq!(screen(Portrait, None).frame_point(0.25, 0.75), (0.25, 0.75));
        // The top left of a picture turned 90° is the frame's bottom left.
        assert_eq!(
            screen(LandscapeLeft, Some(LandscapeLeft)).frame_point(0., 0.),
            (0., 1.)
        );
        assert_eq!(
            screen(LandscapeRight, Some(LandscapeRight)).frame_point(0., 0.),
            (1., 0.)
        );
        assert_eq!(
            screen(PortraitUpsideDown, None).frame_point(0.25, 0.75),
            (0.75, 0.25)
        );
        // A screen drawn upright takes touches as they are, wherever the device faces.
        assert_eq!(
            screen(LandscapeLeft, Some(Portrait)).frame_point(0.25, 0.75),
            (0.25, 0.75)
        );
    }

    #[test]
    fn reads_the_helper_messages() {
        assert_eq!(read_helper_message(&[0x83]), HelperMessage::InputAdmitted);
        let mut config = vec![0x82];
        config.extend_from_slice(
            br#"{"width":1206,"height":2622,"orientation":"landscape_left","screenOrientation":"portrait","inputUnavailable":false,"screenId":1}"#,
        );
        assert_eq!(
            read_helper_message(&config),
            HelperMessage::Screen(screen(
                Orientation::LandscapeLeft,
                Some(Orientation::Portrait)
            ))
        );
        assert_eq!(
            read_helper_message(&[0x90, b'{', b'}']),
            HelperMessage::Other
        );
    }

    #[test]
    fn a_touch_goes_in_frame_coordinates() {
        let sideways = screen(Orientation::LandscapeLeft, Some(Orientation::LandscapeLeft));
        let message = touch_message(&sideways, TouchPhase::Begin, 0., 0.);
        assert_eq!(message[0], 0x03);
        let body: serde_json::Value = serde_json::from_slice(&message[1..]).unwrap();
        assert_eq!(body, json!({ "type": "begin", "x": 0.0, "y": 1.0 }));
    }

    #[test]
    fn hub_addresses_go_through_the_server() {
        let urls = hub_urls("ws://127.0.0.1:4317/", "/api/device-hub", "ABC 1");
        assert_eq!(
            urls.video,
            "http://127.0.0.1:4317/api/device-hub/vendor/serve-sim/helper/ABC%201/stream.avcc"
        );
        assert_eq!(
            urls.helper,
            "ws://127.0.0.1:4317/api/device-hub/vendor/serve-sim/helper/ws?device=ABC%201"
        );
        let secure = hub_urls("wss://host", "/api/device-hub", "d");
        assert!(
            secure.video.starts_with("https://host/") && secure.helper.starts_with("wss://host/")
        );
    }

    #[test]
    fn reads_the_parameter_sets_of_a_recorded_avcc() {
        // The description an iPhone 16 Pro simulator's hub sent.
        let avcc = (0..74)
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(
                    &"01640033ffe1001627640033ac13143c04c0149e6a9a81010103c20108f801000428ee3cb0"
                        [i..i + 2],
                    16,
                )
                .unwrap()
            })
            .collect::<Vec<u8>>();
        let config = decoder_config(&avcc).unwrap();
        assert_eq!(config.nal_length_size, 4);
        assert_eq!(config.sps.len(), 1);
        assert_eq!(config.sps[0].len(), 0x16);
        // NAL unit types: 7 is a sequence parameter set, 8 a picture one.
        assert_eq!(config.sps[0][0] & 0x1f, 7);
        assert_eq!(config.pps, [vec![0x28, 0xee, 0x3c, 0xb0]]);
        assert_eq!(decoder_config(&avcc[..10]), None);
    }

    #[test]
    fn turning_goes_round_a_quarter_at_a_time() {
        let mut orientation = Orientation::Portrait;
        let mut seen = Vec::new();
        for _ in 0..4 {
            orientation = orientation.turned();
            seen.push(orientation);
        }
        assert_eq!(seen.last(), Some(&Orientation::Portrait));
        assert_eq!(orientation_message(Orientation::LandscapeLeft)[0], 0x07);
    }
}
