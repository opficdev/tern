//! Puts the count of threads with unseen notifications on tern's Dock icon,
//! as Electron's `app.setBadgeCount` does for upstream's desktop app.

use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use objc2_foundation::NSString;

/// Shows `label` on the Dock icon, or takes the badge off with `None`.
/// Does nothing off the main thread, where AppKit may not be touched.
pub fn set_badge(label: Option<&str>) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let tile = NSApplication::sharedApplication(main).dockTile();
    tile.setBadgeLabel(label.map(NSString::from_str).as_deref());
}
