//! The notifications' text, in English and Korean: a notification's title,
//! muting a thread, turning notifications on or off, and their settings.
//! `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_text::Locale;

/// The notifications' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The notifications' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_text::pick(locale, &EN, &KO)
}

pub struct Text {
    // The menu bar, the key map and the palette: turning notifications on or off.
    pub notify_menu: &'static str,

    // A thread's menu.
    pub mute_notifications: &'static str,

    // A notification's title.
    pub thread_completed: &'static str,
    pub approval_needed: &'static str,
    pub input_needed: &'static str,
    pub usage_limit_reached: &'static str,
    pub thread_failed: &'static str,

    // The settings page's Notifications section.
    pub section_notifications: &'static str,
    pub section_notifications_help: &'static str,
    pub setting_notifications: &'static str,
    pub setting_notifications_help: &'static str,
    pub setting_notifications_keywords: &'static str,
}

static EN: Text = Text {
    notify_menu: "Notify When Threads Finish or Need You",

    mute_notifications: "Mute Notifications",

    thread_completed: "Thread completed",
    approval_needed: "Approval needed",
    input_needed: "Input needed",
    usage_limit_reached: "Usage limit reached",
    thread_failed: "Thread failed",

    section_notifications: "Notifications",
    section_notifications_help: "Alerts when a thread finishes or needs you",
    setting_notifications: "Notifications",
    setting_notifications_help: "Tell me when a thread finishes or needs me while tern is in the background.",
    setting_notifications_keywords: "alert banner",
};

static KO: Text = Text {
    notify_menu: "스레드가 끝나거나 응답이 필요하면 알림",

    mute_notifications: "알림 끄기",

    thread_completed: "스레드 완료",
    approval_needed: "승인 필요",
    input_needed: "입력 필요",
    usage_limit_reached: "사용량 한도 도달",
    thread_failed: "스레드 실패",

    section_notifications: "알림",
    section_notifications_help: "스레드가 끝나거나 확인이 필요할 때",
    setting_notifications: "알림",
    setting_notifications_help: "다른 앱을 쓰는 동안 스레드가 끝나거나 확인이 필요하면 알림을 보내요.",
    setting_notifications_keywords: "배너 notification",
};
