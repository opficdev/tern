//! Simulators and emulators a server drives, and the hub that streams them.
//!
//! Ported from `upstream/packages/contracts/src/device.ts`. Only the fields
//! tern reads are here.

use serde::{Deserialize, Serialize};

use crate::ids::ThreadId;

/// Streams the server's [`DeviceServiceState`] as it changes. Takes `{}`.
pub const SUBSCRIBE_DEVICE_STATE: &str = "subscribeDeviceState";
/// Takes a [`DeviceOpenInput`]: boots the device if it is off and ties it to a
/// thread.
pub const DEVICE_OPEN: &str = "device.open";
/// Takes a [`DeviceCloseInput`].
pub const DEVICE_CLOSE: &str = "device.close";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceServiceState {
    #[serde(default)]
    pub devices: Vec<DeviceSummary>,
    /// Which thread has which device open.
    #[serde(default)]
    pub sessions: Vec<DeviceSession>,
    /// Where the server serves the hub, such as `/api/device-hub`.
    #[serde(default)]
    pub hub_base_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub host_id: String,
    pub id: String,
    /// `ios` or `android`.
    pub platform: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub booted: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSession {
    pub thread_id: ThreadId,
    pub host_id: String,
    pub device_id: String,
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceOpenInput {
    pub thread_id: ThreadId,
    pub host_id: String,
    pub device_id: String,
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCloseInput {
    pub host_id: String,
    pub thread_id: ThreadId,
    pub device_id: String,
}
