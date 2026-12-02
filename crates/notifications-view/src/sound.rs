//! Plays upstream's two notification sounds through `NSSound`.
//!
//! Upstream plays them itself rather than through the notification, whose
//! own sound it turns off, so a sound plays whether or not a notification
//! shows, and without asking macOS to let notifications make sounds.

use std::cell::RefCell;
use std::collections::HashMap;

use objc2::AllocAnyThread as _;
use objc2::rc::Retained;
use objc2_app_kit::NSSound;
use objc2_foundation::NSData;
use tern_notifications::mode::Sound;

thread_local! {
    /// Each sound, loaded the first time it plays.
    static SOUNDS: RefCell<HashMap<Sound, Retained<NSSound>>> = RefCell::new(HashMap::new());
}

fn bytes(sound: Sound) -> &'static [u8] {
    match sound {
        Sound::Completion => include_bytes!("../assets/notification-completion.mp3"),
        Sound::Input => include_bytes!("../assets/notification-input.mp3"),
    }
}

/// Plays `sound`, unless it is still playing: a burst of the same alert
/// plays it once, as upstream's does.
pub fn play(sound: Sound) {
    SOUNDS.with_borrow_mut(|sounds| {
        let player = match sounds.get(&sound) {
            Some(player) => player.clone(),
            None => {
                let data = NSData::with_bytes(bytes(sound));
                let Some(player) = NSSound::initWithData(NSSound::alloc(), &data) else {
                    return;
                };
                sounds.insert(sound, player.clone());
                player
            }
        };
        if !player.isPlaying() {
            player.play();
        }
    });
}
