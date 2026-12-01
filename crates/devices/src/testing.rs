//! Fakes of the server's devices, for tests and examples that run without
//! a server. Behind the `testing` feature.

use tern_protocol::device::DeviceServiceState;

/// A server whose hub is ready on this machine, with iOS simulators and
/// Android emulators to start, one of each running and one phone.
pub fn device_state() -> DeviceServiceState {
    let device = |id: &str, platform: &str, name: &str, version: &str, booted: bool| {
        serde_json::json!({
            "hostId": "local",
            "id": id,
            "platform": platform,
            "name": name,
            "version": version,
            "booted": booted,
        })
    };
    let mut phone = device("pixel-8", "android", "Pixel 8", "15", true);
    phone["physical"] = true.into();
    serde_json::from_value(serde_json::json!({
        "hostStatus": "ready",
        "hosts": [{
            "id": "local",
            "label": "This machine",
            "kind": "local",
            "platforms": [
                { "platform": "ios", "available": true },
                { "platform": "android", "available": true },
            ],
            "hubInstalled": true,
            "agentDeviceInstalled": true,
        }],
        "devices": [
            device("iphone-17-pro", "ios", "iPhone 17 Pro", "26.1", true),
            device("iphone-air", "ios", "iPhone Air", "26.1", false),
            device("ipad-pro-13", "ios", "iPad Pro 13-inch (M5)", "26.1", false),
            device("pixel-9-api-36", "android", "Pixel 9 API 36", "16", false),
            device("medium-phone-api-35", "android", "Medium Phone API 35", "15", true),
            phone,
        ],
        "onboardingCompleted": true,
        "agentAccessEnabled": true,
        "hubBasePath": "/api/device-hub",
    }))
    .expect("the fake device state matches the protocol")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_fake_state_is_ready_with_devices_of_both_platforms() {
        let state = super::device_state();
        assert!(crate::readiness(&state).ready);
        assert!(!crate::needs_setup(&state));
        assert_eq!(state.devices.len(), 6);
    }
}
