//! The text of the views the app still draws, in English and Korean: the
//! menu bar, the settings page and its shortcuts, the model picker, the status
//! bar and the dialogs. Each feature's own text is in its view crate's
//! `text.rs`.
//!
//! Each language is one [`Strings`] table, so a string missing from either
//! does not compile. A lookup reads a `&'static str` and copies nothing.
//! Text from the server or the agent is shown as it came.

use gpui_kit::App;
use tern_text::Locale;

use tern_ui::text::locale;

/// tern's text in the language it shows now.
pub fn t(cx: &App) -> &'static Strings {
    strings(locale(cx))
}

/// The name of a model option, such as its reasoning effort. The server names
/// options in English; known ones get the user's language, the rest keep the
/// server's name.
pub fn option_name(cx: &App, id: &str, label: &str) -> String {
    let korean = match (locale(cx), id) {
        (Locale::Korean, "effort" | "reasoningEffort") => Some("추론 강도"),
        (Locale::Korean, "serviceTier") => Some("처리 속도"),
        (Locale::Korean, "fastMode") => Some("빠른 모드"),
        (Locale::Korean, "thinking") => Some("생각하기"),
        _ => None,
    };
    korean.map_or_else(|| label.to_owned(), str::to_owned)
}

/// The name of one choice of a model option, as [`option_name`] does for the
/// option.
pub fn choice_name(cx: &App, option: &str, id: &str, label: &str) -> String {
    let korean = match (locale(cx), option, id) {
        (Locale::Korean, "effort" | "reasoningEffort", choice) => match choice {
            "default" => Some("기본"),
            "none" => Some("없음"),
            "minimal" => Some("최소"),
            "low" => Some("낮음"),
            "medium" => Some("보통"),
            "high" => Some("높음"),
            "xhigh" => Some("매우 높음"),
            "max" => Some("최대"),
            _ => None,
        },
        (Locale::Korean, "serviceTier", "default") => Some("표준"),
        _ => None,
    };
    korean.map_or_else(|| label.to_owned(), str::to_owned)
}

pub fn strings(locale: Locale) -> &'static Strings {
    tern_text::pick(locale, &EN, &KO)
}

pub struct Strings {
    // The menu bar.
    pub menu_quit: &'static str,
    pub menu_file: &'static str,
    pub menu_new_thread: &'static str,
    pub menu_add_server: &'static str,
    pub menu_edit: &'static str,
    pub menu_view: &'static str,
    pub menu_appearance: &'static str,
    pub appearance_system: &'static str,
    pub appearance_light: &'static str,
    pub appearance_dark: &'static str,
    pub menu_language: &'static str,
    pub language_system: &'static str,
    pub menu_open_files: &'static str,
    pub open_in_tern: &'static str,
    pub open_with_their_app: &'static str,
    pub open_in_finder: &'static str,
    pub open_in_browser: &'static str,
    pub show_status_bar: &'static str,
    pub menu_go: &'static str,
    pub menu_thread: &'static str,
    pub choose_model: &'static str,
    pub choose_permissions: &'static str,

    // The top bar.
    pub add_project: &'static str,
    pub add_project_prompt: &'static str,

    // The connection's status.
    pub connecting: &'static str,

    // The sidebar.
    pub usage_limits: &'static str,
    pub new_thread: &'static str,
    pub not_connected: &'static str,
    pub connected: &'static str,
    pub loading_threads: &'static str,
    pub disconnected_retrying: fn(&str) -> String,
    pub add_server: &'static str,
    pub remove_server: &'static str,
    pub dismiss: &'static str,
    pub could_not_do_that: fn(&str) -> String,
    pub no_model_to_start_with: &'static str,
    pub no_machine_to_reference: &'static str,

    // Thread and project menus.
    pub mark_unread: &'static str,
    pub rename: &'static str,
    pub delete_ellipsis: &'static str,
    pub remove_ellipsis: &'static str,
    /// The Copy submenu of a thread's menu, and what it copies.
    pub copy_title: &'static str,
    pub copy_thread_id: &'static str,
    pub copy_session_id: &'static str,
    pub copy_folder_path: &'static str,
    pub copy_path: &'static str,
    pub mark_read: &'static str,
    pub reveal_in_finder: &'static str,
    /// The Copy submenu of a thread's menu, and the composer's menu.
    pub copy: &'static str,
    /// The composer's menu.
    pub cut: &'static str,
    pub paste: &'static str,
    pub select_all: &'static str,

    // Dialogs.
    pub cancel: &'static str,
    pub save: &'static str,
    pub rename_thread: &'static str,
    pub rename_project: &'static str,
    pub remove_project_title: &'static str,
    pub remove_project_body: fn(&str) -> String,
    pub remove_server_title: &'static str,
    pub remove_server_body: fn(&str) -> String,
    pub remove: &'static str,
    pub delete_thread_title: &'static str,
    pub delete_thread_body: fn(&str) -> String,
    pub delete: &'static str,

    // The main area.
    pub add_a_project: &'static str,
    pub no_threads_yet: &'static str,
    pub select_a_thread: &'static str,

    // The model picker.
    pub choose_a_model: &'static str,
    pub search_models: &'static str,
    pub favorites: &'static str,
    pub add_to_favorites: &'static str,
    pub remove_from_favorites: &'static str,
    pub no_favorites_yet: &'static str,
    pub no_models_found: &'static str,
    pub show_more: &'static str,
    pub show_less: &'static str,
    /// Marks the choice a model uses unless told otherwise.
    pub default_choice: &'static str,
    /// Heads the option column of a model without a reasoning control.
    pub options_heading: &'static str,
    pub effort_heading: &'static str,
    pub no_effort_levels: &'static str,
    pub option_on: &'static str,
    pub option_off: &'static str,
    pub speed_standard: &'static str,
    pub speed_fast: &'static str,
    pub permissions_mode: fn(&str) -> String,
    pub plan_tooltip: &'static str,

    // The settings page.
    pub menu_settings: &'static str,
    pub settings_title: &'static str,
    pub back_to_app: &'static str,
    pub settings_search: &'static str,
    pub no_settings_found: fn(&str) -> String,
    pub group_general: &'static str,
    pub group_server: &'static str,
    pub group_help: &'static str,
    pub section_appearance: &'static str,
    pub section_appearance_help: &'static str,
    pub section_files: &'static str,
    pub section_files_help: &'static str,
    pub section_ai: &'static str,
    pub section_ai_help: &'static str,
    pub section_shortcuts: &'static str,
    pub section_shortcuts_help: &'static str,
    pub setting_theme: &'static str,
    pub setting_theme_help: &'static str,
    pub setting_theme_keywords: &'static str,
    pub setting_language: &'static str,
    pub setting_language_help: &'static str,
    pub setting_language_keywords: &'static str,
    pub setting_chat_width: &'static str,
    pub setting_chat_width_help: &'static str,
    pub setting_chat_width_keywords: &'static str,
    pub chat_width_comfortable: &'static str,
    pub chat_width_wide: &'static str,
    pub chat_width_full: &'static str,
    pub setting_text_size: &'static str,
    pub setting_text_size_help: &'static str,
    pub setting_text_size_keywords: &'static str,
    pub text_size_choice: fn(u8, bool) -> String,
    pub setting_status_bar: &'static str,
    pub setting_status_bar_help: &'static str,
    pub setting_status_bar_keywords: &'static str,
    pub setting_open_files: &'static str,
    pub setting_open_files_help: &'static str,
    pub setting_open_files_keywords: &'static str,
    pub shortcuts_search: &'static str,
    pub shortcuts_reset_all: &'static str,
    pub no_shortcuts_found: fn(&str) -> String,
    /// The tooltip of a changed shortcut's button back to tern's.
    pub shortcut_reset: &'static str,
    /// Beside a command whose shortcut the user changed.
    pub shortcut_modified: &'static str,
    /// In place of the keys of a command with no shortcut.
    pub shortcut_none: &'static str,
    /// In place of the keys while the new ones are recorded.
    pub shortcut_press_keys: &'static str,
    pub shortcut_recording_help: &'static str,
    pub shortcut_needs_modifier: &'static str,
    pub shortcut_unknown_key: &'static str,
    /// The keys pressed, and the commands that have them already.
    pub shortcut_taken: fn(&str, &str) -> String,
    /// The other commands with the same keys, from a hand-edited file.
    pub shortcut_also_used: fn(&str) -> String,
    pub shortcut_replace: &'static str,
    pub open_settings: &'static str,
    pub shortcut_group_general: &'static str,
    pub shortcut_group_threads: &'static str,
    pub shortcut_group_view: &'static str,

    // The file and device panels.
    pub close: &'static str,
    /// The "+" after the right panel's tabs.
    pub add_panel_tool: &'static str,
    /// The panel's launcher, with no tab open and in the "+" menu.
    pub open_a_surface: &'static str,
    pub surface_files: &'static str,
    pub surface_diff: &'static str,
    pub surface_pull_request: &'static str,
    pub surface_emulator: &'static str,
    pub surface_needs_thread: &'static str,
    pub surface_needs_project: &'static str,
    pub surface_needs_git: &'static str,
    pub surface_needs_pull_request: &'static str,
    pub surface_needs_this_mac: &'static str,
    /// The floating player's actions.
    pub back_to_panel: &'static str,
    pub close_floating: &'static str,
    pub preview_window: fn(&str) -> String,
    pub choose_ellipsis: &'static str,
    pub reset_to_automatic: &'static str,

    // The status bar's usage limits.
    pub usage_of: fn(&str) -> String,
    /// A provider's entry in the menu that chooses which show in the status bar.
    pub usage_menu_item: fn(&str) -> String,
    pub usage_needs_access: &'static str,
    pub usage_unavailable: &'static str,
    pub usage_not_checked: &'static str,
    pub refresh_usage: &'static str,
    pub allow_usage_access: &'static str,
    pub allow_usage_access_title: &'static str,
    pub allow_usage_access_body: fn(&str) -> String,
    pub allow: &'static str,
    /// Banked resets, and when the next expires.
    pub reset_credits: fn(u64, Option<&str>) -> String,
    /// One kind of banked reset, how many are left, and when they expire.
    pub reset_option: fn(&str, u64, Option<&str>) -> String,
    pub use_reset: &'static str,
    pub use_reset_title: &'static str,
    pub use_reset_body: &'static str,
    pub use_reset_option_body: fn(&str, &str) -> String,
    pub reset_done: &'static str,
    pub reset_nothing: &'static str,
    pub reset_no_credit: &'static str,
    pub reset_already_used: &'static str,
    pub reset_answered: &'static str,
    // The panel toggle.
    pub show_right_panel: &'static str,
    pub hide_right_panel: &'static str,
    // The Integrations section, and the words every CLI setting shows.
    pub section_integrations: &'static str,
    pub section_integrations_help: &'static str,
    pub docker_cli_automatic: &'static str,
    pub docker_cli_checking: &'static str,
    pub docker_cli_failed: fn(&str, &str) -> String,
    pub docker_cli_missing: &'static str,
    pub docker_cli_not_executable: &'static str,
    pub section_local_server: &'static str,
    pub section_local_server_help: &'static str,
    pub setting_local_auto_connect: &'static str,
    pub setting_local_auto_connect_help: &'static str,
    pub setting_local_auto_start: &'static str,
    pub setting_local_auto_start_help: &'static str,
    pub setting_local_keep_running: &'static str,
    pub setting_local_keep_running_help: &'static str,
    pub setting_via_tern_server: &'static str,
    pub setting_via_tern_server_help: &'static str,
    pub setting_local_keywords: &'static str,
    pub setting_t3_cli: &'static str,
    pub setting_t3_cli_help: &'static str,
    pub setting_t3_cli_keywords: &'static str,
    pub t3_cli_found: fn(&str, &str) -> String,
    pub t3_cli_none: &'static str,
}

pub static EN: Strings = Strings {
    menu_quit: "Quit tern",
    menu_file: "File",
    menu_new_thread: "New Thread",
    menu_add_server: "Add Server…",
    menu_edit: "Edit",
    menu_view: "View",
    menu_appearance: "Appearance",
    appearance_system: "System",
    appearance_light: "Light",
    appearance_dark: "Dark",
    menu_language: "Language",
    language_system: "System",
    menu_open_files: "Open Files",
    open_in_tern: "In tern",
    open_with_their_app: "With Their App",
    open_in_finder: "In Finder",
    open_in_browser: "In Browser",
    show_status_bar: "Show Status Bar",
    menu_go: "Go",
    menu_thread: "Thread",
    choose_model: "Choose Model",
    choose_permissions: "Choose Permissions",

    add_project: "Add project",
    add_project_prompt: "Add",

    connecting: "Connecting…",

    usage_limits: "Usage Limits",
    new_thread: "New thread",
    not_connected: "Not connected",
    connected: "Connected",
    loading_threads: "Loading threads…",
    disconnected_retrying: |reason| format!("Disconnected, retrying. {reason}"),
    add_server: "Add server",
    remove_server: "Remove server…",
    dismiss: "Dismiss",
    could_not_do_that: |error| format!("Could not do that: {error}"),
    no_model_to_start_with: "no thread on this server names a model to start with yet",
    no_machine_to_reference: "This server did not say which machine it is, so the thread cannot be referenced from another project.",

    mark_unread: "Mark as unread",
    rename: "Rename…",
    delete_ellipsis: "Delete…",
    remove_ellipsis: "Remove…",
    copy_title: "Title",
    copy_thread_id: "Thread ID",
    copy_session_id: "Provider Session ID",
    copy_folder_path: "Folder Path",
    copy_path: "Copy Path",
    mark_read: "Mark as read",
    reveal_in_finder: "Reveal in Finder",
    cut: "Cut",
    paste: "Paste",
    select_all: "Select All",

    cancel: "Cancel",
    save: "Save",
    rename_thread: "Rename thread",
    rename_project: "Rename project",
    remove_server_title: "Remove server?",
    remove_server_body: |name| {
        format!(
            "tern forgets its session with {name} and stops connecting to it. Its projects and threads stay on the server. Pair again to use it."
        )
    },
    remove_project_title: "Remove project?",
    remove_project_body: |title| {
        format!(
            "“{title}” and its threads will be removed from the server. Its folder stays on disk."
        )
    },
    remove: "Remove",
    delete_thread_title: "Delete thread?",
    delete_thread_body: |title| {
        format!("“{title}” and its history will be deleted. This cannot be undone.")
    },
    delete: "Delete",

    add_a_project: "Add a project to start a thread in it.",
    no_threads_yet: "This server has no threads yet. Press + beside a project to start one.",
    select_a_thread: "Select a thread.",

    copy: "Copy",

    choose_a_model: "Choose a model",
    search_models: "Search models...",
    favorites: "Favorites",
    add_to_favorites: "Add to favorites",
    remove_from_favorites: "Remove from favorites",
    no_favorites_yet: "No favorites yet",
    no_models_found: "No models found",
    show_more: "Show more",
    show_less: "Show less",
    default_choice: "Default",
    options_heading: "Options",
    effort_heading: "Effort",
    no_effort_levels: "No effort levels",
    option_on: "On",
    option_off: "Off",
    speed_standard: "Standard",
    speed_fast: "Fast",
    permissions_mode: |mode| format!("Permissions: {mode}"),
    plan_tooltip: "Plan before acting",

    menu_settings: "Settings…",
    settings_title: "Settings",
    back_to_app: "Back to App",
    settings_search: "Search settings",
    no_settings_found: |query| format!("No settings found for “{query}”"),
    group_general: "General",
    group_server: "Server",
    group_help: "Help",
    section_appearance: "Appearance",
    section_appearance_help: "Theme, language, chat width and text size",
    section_files: "Files",
    section_files_help: "Where files in the conversation open",
    section_ai: "AI",
    section_ai_help: "Prompt suggestions, skills and follow-ups",
    section_shortcuts: "Keyboard shortcuts",
    section_shortcuts_help: "Click a shortcut, then press the new keys",
    setting_theme: "Theme",
    setting_theme_help: "Light or dark, or as macOS is set.",
    setting_theme_keywords: "appearance mode color dark light",
    setting_language: "Language",
    setting_language_help: "The language of tern's own text.",
    setting_language_keywords: "locale english korean",
    setting_chat_width: "Chat width",
    setting_chat_width_help: "How wide messages and the composer can grow on large windows.",
    setting_chat_width_keywords: "column narrow wide full",
    chat_width_comfortable: "Comfortable",
    chat_width_wide: "Wide",
    chat_width_full: "Full",
    setting_text_size: "Text size",
    setting_text_size_help: "The size of tern's text. Spacing and the chat width grow with it.",
    setting_text_size_keywords: "font zoom scale",
    text_size_choice: |pixels, default| {
        if default {
            format!("{pixels} px (default)")
        } else {
            format!("{pixels} px")
        }
    },
    setting_status_bar: "Status bar",
    setting_status_bar_help: "Show each provider's usage limits along the bottom of the window.",
    setting_status_bar_keywords: "usage limits quota bottom bar",
    setting_open_files: "Open files",
    setting_open_files_help: "Where files named in the conversation open.",
    setting_open_files_keywords: "viewer finder browser app",
    shortcuts_search: "Search commands or keys",
    shortcuts_reset_all: "Reset All",
    no_shortcuts_found: |query| format!("No shortcuts found for “{query}”"),
    shortcut_reset: "Reset to Default",
    shortcut_modified: "Modified",
    shortcut_none: "None",
    shortcut_press_keys: "Press keys…",
    shortcut_recording_help: "Press the new shortcut. Esc cancels.",
    shortcut_needs_modifier: "Hold ⌘, ⌃ or ⌥ with the key.",
    shortcut_unknown_key: "That key can't be a shortcut.",
    shortcut_taken: |keys, commands| format!("{keys} is already used for {commands}."),
    shortcut_also_used: |commands| format!("Also used for {commands}"),
    shortcut_replace: "Replace",
    open_settings: "Open Settings",
    shortcut_group_general: "General",
    shortcut_group_threads: "Threads",
    shortcut_group_view: "View",

    close: "Close",
    add_panel_tool: "Add to panel",
    open_a_surface: "Open a surface",
    surface_files: "Files",
    surface_diff: "Diff",
    surface_pull_request: "Pull request",
    surface_emulator: "Emulator",
    surface_needs_thread: "Available from a thread.",
    surface_needs_project: "Available when a project is open.",
    surface_needs_git: "Available for Git repositories.",
    surface_needs_pull_request: "No pull request on this branch yet.",
    surface_needs_this_mac: "Available for a server on this Mac.",
    back_to_panel: "Open in Right Panel",
    close_floating: "Close Floating Preview",
    preview_window: |name| format!("Preview — {name}"),
    choose_ellipsis: "Choose…",
    reset_to_automatic: "Reset to Automatic",

    usage_of: |name| format!("{name} usage"),
    usage_menu_item: |name| format!("{name} Usage"),
    usage_needs_access: "Allow usage access to show this provider's limits.",
    usage_unavailable: "Could not read limits.",
    usage_not_checked: "Not checked",
    refresh_usage: "Refresh Usage Limits",
    allow_usage_access: "Allow Usage Access",
    allow_usage_access_title: "Allow usage access?",
    allow_usage_access_body: |name| {
        format!(
            "The server will read {name}'s sign-in and local usage files to show its limits. This is saved on the server."
        )
    },
    allow: "Allow",
    reset_credits: |count, expires| {
        let credits = if count == 1 {
            "reset credit"
        } else {
            "reset credits"
        };
        match (count, expires) {
            (0, _) => "No reset credits banked".to_owned(),
            (_, Some(expires)) => format!("{count} {credits} banked, next expires in {expires}"),
            (_, None) => format!("{count} {credits} banked"),
        }
    },
    reset_option: |label, count, expires| match expires {
        Some(expires) => format!("{label}. {count} left. Expires in {expires}."),
        None => format!("{label}. {count} left."),
    },
    use_reset: "Reset Now",
    use_reset_title: "Use a reset credit?",
    use_reset_body: "This redeems one credit on your account and clears the current limit windows. It cannot be undone.",
    use_reset_option_body: |label, description| {
        format!("{label}: {description} This cannot be undone.")
    },
    reset_done: "Limits reset.",
    reset_nothing: "There was nothing to reset.",
    reset_no_credit: "No reset credit was left.",
    reset_already_used: "That credit was already used.",
    reset_answered: "The server answered the reset.",

    show_right_panel: "Show Panel",
    hide_right_panel: "Hide Panel",
    section_integrations: "Integrations",
    section_integrations_help: "Tools tern runs, such as Git and Docker",
    docker_cli_automatic: "Automatic",
    docker_cli_checking: "Checking…",
    docker_cli_failed: |path, error| format!("Cannot run {path}: {error}"),
    docker_cli_missing: "there is no file there",
    docker_cli_not_executable: "it is not a program",
    section_local_server: "Local server",
    section_local_server_help: "Connecting to and running the server on this Mac",
    setting_local_auto_connect: "Connect to a local server automatically",
    setting_local_auto_connect_help: "When a server runs on this Mac, tern connects to it on launch, with no code to paste.",
    setting_local_auto_start: "Start a local server when none is running",
    setting_local_auto_start_help: "tern runs `t3 serve` in the background and restarts it if it crashes. Its log is ~/Library/Application Support/tern/local-server.log.",
    setting_local_keep_running: "Keep the server running after quitting",
    setting_local_keep_running_help: "Leave the server tern started running when tern quits, so other devices can still reach it.",
    setting_via_tern_server: "Connect through tern-server",
    setting_via_tern_server_help: "tern runs tern-server in front of the server on this Mac and connects through it. Turned off, tern connects to the server directly.",
    setting_local_keywords: "local server t3 serve pair connect start background tern-server proxy",
    setting_t3_cli: "t3 CLI path",
    setting_t3_cli_help: "The t3 command tern runs to pair with and start the server on this Mac. Leave it empty to look on PATH, in ~/.local/bin and in ~/.t3/bin.",
    setting_t3_cli_keywords: "t3 cli path binary command",
    t3_cli_found: |version, path| format!("Found t3 {version} at {path}."),
    t3_cli_none: "No t3 command found. Install the t3 CLI, or choose where it is.",
};

pub static KO: Strings = Strings {
    menu_quit: "tern 종료",
    menu_file: "파일",
    menu_new_thread: "새 스레드",
    menu_add_server: "서버 추가…",
    menu_edit: "편집",
    menu_view: "보기",
    menu_appearance: "모양",
    appearance_system: "시스템 설정",
    appearance_light: "라이트",
    appearance_dark: "다크",
    menu_language: "언어",
    language_system: "시스템 설정",
    menu_open_files: "파일 열기",
    open_in_tern: "tern에서",
    open_with_their_app: "기본 앱으로",
    open_in_finder: "Finder에서",
    open_in_browser: "브라우저에서",
    show_status_bar: "상태 표시줄 표시",
    menu_go: "이동",
    menu_thread: "스레드",
    choose_model: "모델 선택",
    choose_permissions: "권한 선택",

    add_project: "프로젝트 추가",
    add_project_prompt: "추가",

    connecting: "연결 중…",

    usage_limits: "사용량 한도",
    new_thread: "새 스레드",
    not_connected: "연결 안 됨",
    connected: "연결됨",
    loading_threads: "스레드 불러오는 중…",
    disconnected_retrying: |reason| format!("연결이 끊겨 다시 연결하는 중이에요. {reason}"),
    add_server: "서버 추가",
    remove_server: "서버 제거…",
    dismiss: "닫기",
    could_not_do_that: |error| format!("실행하지 못했어요: {error}"),
    no_model_to_start_with: "이 서버에 모델이 정해진 스레드가 아직 없어서 새 스레드를 시작할 수 없어요",
    no_machine_to_reference: "이 서버가 어떤 컴퓨터인지 알 수 없어서 다른 프로젝트에서 이 스레드를 참조할 수 없어요.",

    mark_unread: "읽지 않음으로 표시",
    rename: "이름 변경…",
    delete_ellipsis: "삭제…",
    remove_ellipsis: "제거…",
    copy_title: "제목",
    copy_thread_id: "스레드 ID",
    copy_session_id: "에이전트 세션 ID",
    copy_folder_path: "폴더 경로",
    copy_path: "경로 복사",
    mark_read: "읽음으로 표시",
    reveal_in_finder: "Finder에서 보기",
    cut: "잘라내기",
    paste: "붙여넣기",
    select_all: "모두 선택",

    cancel: "취소",
    save: "저장",
    rename_thread: "스레드 이름 변경",
    rename_project: "프로젝트 이름 변경",
    remove_project_title: "프로젝트를 제거할까요?",
    remove_server_title: "서버를 제거할까요?",
    remove_server_body: |name| {
        format!(
            "“{name}” 서버의 세션을 지우고 더 이상 연결하지 않아요. 프로젝트와 스레드는 서버에 그대로 남아요. 다시 쓰려면 다시 페어링하세요."
        )
    },
    remove_project_body: |title| {
        format!("“{title}” 프로젝트와 스레드가 서버에서 제거돼요. 폴더는 디스크에 그대로 남아요.")
    },
    remove: "제거",
    delete_thread_title: "스레드를 삭제할까요?",
    delete_thread_body: |title| {
        format!("“{title}” 스레드와 대화 기록이 삭제돼요. 되돌릴 수 없어요.")
    },
    delete: "삭제",

    add_a_project: "프로젝트를 추가하면 스레드를 시작할 수 있어요.",
    no_threads_yet: "이 서버에는 아직 스레드가 없어요. 프로젝트 옆의 +를 눌러 시작하세요.",
    select_a_thread: "스레드를 선택하세요.",

    copy: "복사",

    choose_a_model: "모델 선택",
    search_models: "모델 검색...",
    favorites: "즐겨찾기",
    add_to_favorites: "즐겨찾기에 추가",
    remove_from_favorites: "즐겨찾기에서 제거",
    no_favorites_yet: "아직 즐겨찾기가 없어요",
    no_models_found: "일치하는 모델이 없어요",
    show_more: "더 보기",
    show_less: "간략히 보기",
    default_choice: "기본값",
    options_heading: "옵션",
    effort_heading: "추론 강도",
    no_effort_levels: "추론 강도 없음",
    option_on: "켜짐",
    option_off: "꺼짐",
    speed_standard: "표준",
    speed_fast: "빠름",
    permissions_mode: |mode| format!("권한: {mode}"),
    plan_tooltip: "실행 전에 계획 세우기",

    menu_settings: "설정…",
    settings_title: "설정",
    back_to_app: "앱으로 돌아가기",
    settings_search: "설정 검색",
    no_settings_found: |query| format!("“{query}”에 해당하는 설정이 없어요"),
    group_general: "일반",
    group_server: "서버",
    group_help: "도움말",
    section_appearance: "모양",
    section_appearance_help: "테마, 언어, 대화 너비, 글자 크기",
    section_files: "파일",
    section_files_help: "대화 속 파일을 여는 곳",
    section_ai: "AI",
    section_ai_help: "다음 프롬프트 제안, 스킬, 실행 중에 보낸 메시지",
    section_shortcuts: "키보드 단축키",
    section_shortcuts_help: "단축키를 클릭하고 새 키를 누르세요",
    setting_theme: "테마",
    setting_theme_help: "라이트나 다크를 고르거나 macOS 설정을 따라요.",
    setting_theme_keywords: "모양 모드 색 다크 라이트 theme",
    setting_language: "언어",
    setting_language_help: "메뉴와 화면에 표시할 언어를 정해요.",
    setting_language_keywords: "한국어 영어 language",
    setting_chat_width: "대화 너비",
    setting_chat_width_help: "창이 넓을 때 대화와 입력창을 어디까지 넓힐지 정해요.",
    setting_chat_width_keywords: "너비 넓게 좁게 width",
    chat_width_comfortable: "기본",
    chat_width_wide: "넓게",
    chat_width_full: "최대",
    setting_text_size: "글자 크기",
    setting_text_size_help: "글자를 키우면 여백과 대화 너비도 같이 커져요.",
    setting_text_size_keywords: "폰트 글꼴 확대 font",
    text_size_choice: |pixels, default| {
        if default {
            format!("{pixels}px (기본)")
        } else {
            format!("{pixels}px")
        }
    },
    setting_status_bar: "상태 표시줄",
    setting_status_bar_help: "창 아래에 에이전트별 사용량 한도를 표시해요.",
    setting_status_bar_keywords: "사용량 한도 usage limit",
    setting_open_files: "파일 열기",
    setting_open_files_help: "대화 속 파일 링크를 누르면 열 곳을 정해요.",
    setting_open_files_keywords: "뷰어 Finder 브라우저 앱",
    shortcuts_search: "명령이나 키로 검색",
    shortcuts_reset_all: "모두 되돌리기",
    no_shortcuts_found: |query| format!("“{query}”에 해당하는 단축키가 없어요"),
    shortcut_reset: "기본값으로 되돌리기",
    shortcut_modified: "변경됨",
    shortcut_none: "없음",
    shortcut_press_keys: "키를 누르세요…",
    shortcut_recording_help: "새 단축키를 누르세요. Esc를 누르면 취소돼요.",
    shortcut_needs_modifier: "⌘, ⌃, ⌥ 중 하나와 함께 누르세요.",
    shortcut_unknown_key: "이 키는 단축키로 쓸 수 없어요.",
    shortcut_taken: |keys, commands| format!("{keys} 키는 이미 “{commands}”에 지정돼 있어요."),
    shortcut_also_used: |commands| format!("“{commands}”에도 지정돼 있어요"),
    shortcut_replace: "바꾸기",
    open_settings: "설정 열기",
    shortcut_group_general: "일반",
    shortcut_group_threads: "스레드",
    shortcut_group_view: "보기",

    close: "닫기",
    add_panel_tool: "패널에 추가",
    open_a_surface: "화면 열기",
    surface_files: "파일",
    surface_diff: "변경 사항",
    surface_pull_request: "풀 리퀘스트",
    surface_emulator: "에뮬레이터",
    surface_needs_thread: "스레드에서 쓸 수 있어요.",
    surface_needs_project: "프로젝트를 열면 쓸 수 있어요.",
    surface_needs_git: "Git 저장소에서 쓸 수 있어요.",
    surface_needs_pull_request: "이 브랜치에는 아직 풀 리퀘스트가 없어요.",
    surface_needs_this_mac: "이 Mac에서 실행 중인 서버에서 쓸 수 있어요.",
    back_to_panel: "오른쪽 패널에서 열기",
    close_floating: "띄운 화면 닫기",
    preview_window: |name| format!("미리 보기 — {name}"),
    choose_ellipsis: "선택…",
    reset_to_automatic: "자동으로 되돌리기",

    usage_of: |name| format!("{name} 사용량"),
    usage_menu_item: |name| format!("{name} 사용량"),
    usage_needs_access: "한도를 보려면 사용량 접근을 허용하세요.",
    usage_unavailable: "한도를 읽지 못했어요.",
    usage_not_checked: "확인 안 됨",
    refresh_usage: "사용량 한도 새로고침",
    allow_usage_access: "사용량 접근 허용",
    allow_usage_access_title: "사용량 접근을 허용할까요?",
    allow_usage_access_body: |name| {
        format!(
            "한도를 확인하려고 서버가 {name}의 로그인 정보와 로컬 사용량 파일을 읽어요. 이 설정은 서버에 저장돼요."
        )
    },
    allow: "허용",
    reset_credits: |count, expires| match (count, expires) {
        (0, _) => "모아 둔 재설정 크레딧이 없어요".to_owned(),
        (_, Some(expires)) => format!("재설정 크레딧 {count}개, 다음 크레딧은 {expires} 후 만료"),
        (_, None) => format!("재설정 크레딧 {count}개"),
    },
    reset_option: |label, count, expires| match expires {
        Some(expires) => format!("{label}. {count}개 남음. {expires} 후 만료."),
        None => format!("{label}. {count}개 남음."),
    },
    use_reset: "지금 재설정",
    use_reset_title: "재설정 크레딧을 사용할까요?",
    use_reset_body: "계정의 크레딧 하나를 써서 지금 한도를 재설정해요. 되돌릴 수 없어요.",
    use_reset_option_body: |label, description| format!("{label}: {description} 되돌릴 수 없어요."),
    reset_done: "한도를 재설정했어요.",
    reset_nothing: "재설정할 사용량이 없었어요.",
    reset_no_credit: "남은 재설정 크레딧이 없어요.",
    reset_already_used: "이미 사용한 크레딧이에요.",
    reset_answered: "서버가 재설정 요청을 처리했어요.",

    show_right_panel: "오른쪽 패널 펼치기",
    hide_right_panel: "오른쪽 패널 접기",
    section_integrations: "연동",
    section_integrations_help: "Git, Docker 같은 외부 도구",
    docker_cli_automatic: "자동",
    docker_cli_checking: "확인하는 중…",
    docker_cli_failed: |path, error| format!("{path}을(를) 실행할 수 없어요: {error}"),
    docker_cli_missing: "그 위치에 파일이 없어요",
    docker_cli_not_executable: "실행할 수 있는 프로그램이 아니에요",
    section_local_server: "로컬 서버",
    section_local_server_help: "이 Mac의 서버 자동 연결과 실행",
    setting_local_auto_connect: "로컬 서버에 자동으로 연결",
    setting_local_auto_connect_help: "이 Mac에서 서버가 실행 중이면 코드 없이 바로 연결해요.",
    setting_local_auto_start: "실행 중인 서버가 없으면 로컬 서버 시작",
    setting_local_auto_start_help: "백그라운드에서 `t3 serve`를 실행하고 서버가 멈추면 다시 시작해요. 로그는 ~/Library/Application Support/tern/local-server.log에 남아요.",
    setting_local_keep_running: "tern을 종료해도 서버 유지",
    setting_local_keep_running_help: "tern을 종료해도 tern이 시작한 서버는 계속 실행돼요. 다른 기기에서도 계속 연결할 수 있어요.",
    setting_via_tern_server: "tern-server를 거쳐 연결",
    setting_via_tern_server_help: "이 Mac의 서버 앞에 tern-server를 실행하고 그 서버를 거쳐 연결해요. 끄면 서버에 바로 연결해요.",
    setting_local_keywords: "로컬 서버 local server t3 serve 페어링 연결 시작 백그라운드 tern-server 프록시 proxy",
    setting_t3_cli: "t3 CLI 경로",
    setting_t3_cli_help: "이 Mac의 서버에 연결하거나 서버를 시작할 때 쓸 t3 명령의 위치예요. 비워 두면 PATH와 ~/.local/bin, ~/.t3/bin에서 찾아요.",
    setting_t3_cli_keywords: "t3 cli 경로 명령 실행 파일",
    t3_cli_found: |version, path| format!("{path}에서 t3 {version}을 찾았어요."),
    t3_cli_none: "t3 명령을 찾지 못했어요. t3 CLI를 설치하거나 t3 위치를 직접 선택하세요.",
};
