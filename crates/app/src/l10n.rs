//! tern's own text, in English and Korean.
//!
//! Each language is one [`Strings`] table, so a string missing from either
//! does not compile. A lookup reads a `&'static str` and copies nothing.
//! Text from the server or the agent is shown as it came.

use gpui_kit::{App, Global};
use tern_client::Locale;
use tern_client::attachments::AttachError;
use tern_client::git_actions::Summary;
use tern_client::pairing::PairingError;
use tern_client::sidebar::status::{Ago, Elapsed};
use tern_client::undo::Action;
use tern_protocol::git::ActionPhase;

use crate::prefs::{self, Language};

/// The language macOS prefers for tern, read once at launch.
pub struct SystemLocale(pub Locale);

impl Global for SystemLocale {}

/// Reads the user's preferred languages from macOS.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn system_locale() -> Locale {
    use objc2_core_foundation::{CFArray, CFLocale, CFRetained, CFString};
    let Some(languages) = CFLocale::preferred_languages() else {
        return Locale::default();
    };
    // SAFETY: CFLocaleCopyPreferredLanguages returns an array of CFStrings.
    let languages: CFRetained<CFArray<CFString>> = unsafe { CFRetained::cast_unchecked(languages) };
    let tags: Vec<String> = languages.iter().map(|tag| tag.to_string()).collect();
    Locale::resolve(tags.iter().map(String::as_str))
}

/// Reads the language from the environment, as other Unix programs do.
#[cfg(not(target_os = "macos"))]
pub fn system_locale() -> Locale {
    let tags = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .collect::<Vec<_>>();
    Locale::resolve(tags.iter().map(String::as_str))
}

/// The language tern shows now: the one chosen in View > Language, or the
/// one macOS prefers.
pub fn locale(cx: &App) -> Locale {
    match prefs::get(cx).language {
        Language::System => cx
            .try_global::<SystemLocale>()
            .map_or_else(Locale::default, |system| system.0),
        Language::English => Locale::English,
        Language::Korean => Locale::Korean,
    }
}

/// tern's text in the language it shows now.
/// The debug "Mac app" tab's text.
#[cfg(all(target_os = "macos", debug_assertions))]
pub struct MacAppStrings {
    pub tab: &'static str,
    pub toggle: &'static str,
    pub hint: &'static str,
    pub no_windows: &'static str,
    pub windows: &'static str,
    pub refresh: &'static str,
}

pub fn t(cx: &App) -> &'static Strings {
    strings(locale(cx))
}

pub fn strings(locale: Locale) -> &'static Strings {
    match locale {
        Locale::English => &EN,
        Locale::Korean => &KO,
    }
}

pub struct Strings {
    // The menu bar.
    pub menu_quit: &'static str,
    pub menu_file: &'static str,
    pub menu_new_thread: &'static str,
    pub menu_add_server: &'static str,
    pub menu_edit: &'static str,
    pub menu_find_thread: &'static str,
    pub undo_thread_action: &'static str,
    pub menu_view: &'static str,
    pub toggle_sidebar: &'static str,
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
    pub notify_menu: &'static str,
    pub show_status_bar: &'static str,
    pub menu_go: &'static str,
    pub previous_thread: &'static str,
    pub next_thread: &'static str,
    pub menu_thread: &'static str,
    pub pin_or_unpin: &'static str,
    pub settle_or_unsettle: &'static str,
    pub regenerate_title: &'static str,
    pub send_next_queued: &'static str,
    pub choose_model: &'static str,
    pub choose_permissions: &'static str,
    pub suggest_next_prompt: &'static str,

    // The top bar.
    pub new_thread_in: fn(&str) -> String,
    pub add_project: &'static str,
    pub add_project_prompt: &'static str,
    /// The folder browser's button to the folder above.
    pub folder_up: &'static str,
    /// Shown in place of folders for a path the server cannot list.
    pub folder_path_hint: &'static str,
    pub no_folders: &'static str,

    // The connect form.
    pub connect_heading: &'static str,
    pub add_server_heading: &'static str,
    pub connect_help: &'static str,
    pub server_placeholder: &'static str,
    pub code_placeholder: &'static str,
    pub connect: &'static str,
    pub connecting: &'static str,
    pub connected_but_unsaved: fn(&str) -> String,
    pub session_rejected: &'static str,
    pub server_session_rejected: fn(&str) -> String,
    pub session_unreadable: fn(&str) -> String,
    pub pairing_error: fn(&PairingError) -> String,

    // The sidebar.
    pub search_placeholder: &'static str,
    pub no_archived_threads: &'static str,
    pub no_thread_matches: &'static str,
    pub archived_threads: &'static str,
    pub back_to_threads: &'static str,
    pub pinned: &'static str,
    pub snoozed: &'static str,
    pub settled: &'static str,
    pub in_messages: &'static str,
    /// A thread's status in the time's place on its sidebar card.
    pub status_setting_up: &'static str,
    pub status_working: &'static str,
    pub status_waiting: &'static str,
    pub status_approval: &'static str,
    pub status_input: &'static str,
    pub status_failed: &'static str,
    pub status_done: &'static str,
    /// How long work has gone on, beside the working status.
    pub elapsed: fn(Elapsed) -> String,
    /// How long ago a thread was active.
    pub ago: fn(Ago) -> String,
    pub usage_limits: &'static str,
    /// The project menu's grouping of one project.
    pub grouping: &'static str,
    pub grouping_global: fn(&str) -> String,
    pub section_sidebar: &'static str,
    pub section_sidebar_help: &'static str,
    pub setting_working_shelf: &'static str,
    pub setting_working_shelf_help: &'static str,
    pub setting_working_shelf_keywords: &'static str,
    pub setting_grouping: &'static str,
    pub setting_grouping_help: &'static str,
    pub setting_grouping_keywords: &'static str,
    pub grouping_repository: &'static str,
    pub grouping_repository_path: &'static str,
    pub grouping_separate: &'static str,
    pub setting_project_order: &'static str,
    pub setting_project_order_help: &'static str,
    pub setting_project_order_keywords: &'static str,
    pub setting_thread_order: &'static str,
    pub setting_thread_order_help: &'static str,
    pub setting_thread_order_keywords: &'static str,
    pub order_last_message: &'static str,
    pub order_created: &'static str,
    /// The row layout's items, where settings place them.
    pub row_item_title: &'static str,
    pub row_item_project_icon: &'static str,
    pub row_item_project_name: &'static str,
    pub row_item_environment: &'static str,
    pub row_item_branch: &'static str,
    pub row_item_pull_request: &'static str,
    pub row_item_provider: &'static str,
    pub row_item_time: &'static str,
    pub setting_row_item_help: &'static str,
    pub setting_row_item_keywords: &'static str,
    pub row_line_top: &'static str,
    pub row_line_middle: &'static str,
    pub row_line_bottom: &'static str,
    pub row_line_hidden: &'static str,
    pub new_thread: &'static str,
    pub not_connected: &'static str,
    pub connected: &'static str,
    pub loading_threads: &'static str,
    pub disconnected_retrying: fn(&str) -> String,
    pub add_server: &'static str,
    pub remove_server: &'static str,
    pub dismiss: &'static str,
    pub could_not_do_that: fn(&str) -> String,
    pub could_not_open: fn(&str, &str) -> String,
    pub title_kept: &'static str,
    pub title_failed: fn(Option<&str>) -> String,
    /// What the undo notice says was done, to how many threads.
    pub undo_notice: fn(Action, usize) -> String,
    pub undo_with_shortcut: &'static str,
    pub no_model_to_start_with: &'static str,
    pub no_machine_to_reference: &'static str,
    pub device: &'static str,

    // Thread and project menus.
    pub pin: &'static str,
    pub unpin: &'static str,
    pub move_up: &'static str,
    pub move_down: &'static str,
    pub settle: &'static str,
    pub unsettle: &'static str,
    pub wake: &'static str,
    pub snooze: &'static str,
    pub move_to_project: &'static str,
    pub mark_unread: &'static str,
    pub rename: &'static str,
    pub archive: &'static str,
    pub restore: &'static str,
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
    pub mute_notifications: &'static str,
    /// The menu of several picked threads.
    pub threads_selected: fn(usize) -> String,
    pub mark_read_count: fn(usize) -> String,
    pub mark_unread_count: fn(usize) -> String,
    pub settle_count: fn(usize) -> String,
    pub archive_count: fn(usize) -> String,
    pub clear_selection: &'static str,
    /// The menus of the conversation, its links and its commands.
    pub copy_as_markdown: &'static str,
    pub copy_selection: &'static str,
    pub rewind_ellipsis: &'static str,
    pub link_open_in_tern: &'static str,
    pub link_open_in_finder: &'static str,
    pub link_open_in_browser: &'static str,
    pub copy_link: &'static str,
    pub copy_relative_path: &'static str,
    pub copy_command: &'static str,
    pub copy_output: &'static str,
    /// The file panel's menu.
    pub copy_path_with_line: &'static str,
    pub open_with_default_app: &'static str,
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

    // The conversation.
    pub composer_placeholder: &'static str,
    pub start_thread_in: fn(&str) -> String,
    pub thread_not_loaded: &'static str,
    pub no_messages_yet: &'static str,
    pub loading_earlier: &'static str,
    pub load_earlier: &'static str,
    pub earlier_failed: fn(&str) -> String,
    pub working: &'static str,
    pub stopping: &'static str,
    pub stop: &'static str,
    pub attached: fn(&str) -> String,
    pub rewind_tooltip: &'static str,
    pub copy: &'static str,
    pub copy_tooltip: &'static str,
    pub fork: &'static str,
    pub fork_tooltip: &'static str,
    pub plan: &'static str,
    pub loading_output: &'static str,
    pub loading: &'static str,
    pub stop_before_rewinding: &'static str,
    pub rewind_title: &'static str,
    pub rewind_body: &'static str,
    pub rewind_conversation_and_files: &'static str,
    pub rewind_conversation: &'static str,
    pub nothing_to_rewind: &'static str,

    // The composer.
    pub attach: &'static str,
    pub attach_tooltip: &'static str,
    pub send: &'static str,
    pub suggested: fn(&str) -> String,
    pub suggestion_keys: &'static str,
    pub could_not_send: fn(&str) -> String,
    pub could_not_read: fn(&str, &str) -> String,
    pub attach_error: fn(&AttachError) -> String,
    pub model: &'static str,
    pub choose_a_model: &'static str,
    pub plan_tooltip: &'static str,

    // The context meter.
    pub context: &'static str,
    pub context_label: fn(&str, &str, u32) -> String,
    pub context_input: &'static str,
    pub context_cached_input: &'static str,
    pub context_output: &'static str,
    pub context_reasoning: &'static str,
    pub context_auto_compacts: fn(u32) -> String,
    pub context_cache_expires: fn(i64) -> String,
    pub context_cache_expired: &'static str,
    pub context_after_compaction: &'static str,

    // The queue.
    pub edit_queued_message: &'static str,
    pub queued_paused: &'static str,
    pub queued_waiting: &'static str,
    pub resume: &'static str,
    pub resume_tooltip: &'static str,
    pub send_now: &'static str,
    pub send_now_tooltip: &'static str,
    pub edit: &'static str,
    pub edit_tooltip: &'static str,
    pub cancel_queued_tooltip: &'static str,

    // What the provider waits on.
    pub own_answer_placeholder: &'static str,
    pub choose_any: fn(&str) -> String,
    pub submit_answers: &'static str,
    pub provider_gone: &'static str,
    /// Heads the card of questions the provider asks.
    pub question_title: &'static str,
    /// The heading and the line above the prompt, per kind of approval.
    pub command_approval: (&'static str, &'static str),
    pub file_change_approval: (&'static str, &'static str),
    pub file_read_approval: (&'static str, &'static str),
    pub permission_approval: (&'static str, &'static str),
    pub app_access_approval: (&'static str, &'static str),
    pub other_approval: (&'static str, &'static str),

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
    pub section_notifications: &'static str,
    pub section_notifications_help: &'static str,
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
    pub setting_notifications: &'static str,
    pub setting_notifications_help: &'static str,
    pub setting_notifications_keywords: &'static str,
    pub setting_suggestions: &'static str,
    pub setting_suggestions_help: &'static str,
    pub setting_suggestions_unknown: &'static str,
    pub setting_suggestions_keywords: &'static str,
    /// The shortcut that opens the threads listed first to ninth.
    pub jump_to_thread: &'static str,

    // The file and device panels.
    pub close: &'static str,
    pub file_line: fn(u32) -> String,
    pub file_line_cut_short: fn(u32) -> String,
    pub cut_short: &'static str,
    pub home: &'static str,
    pub rotate: &'static str,
    pub fold: &'static str,
    pub unfold: &'static str,
    /// The device panel's toggle for the device's frame.
    pub device_frame: &'static str,
    pub show_device_frame: &'static str,
    pub choose_xcode: &'static str,
    /// Why the device panel cannot draw the device's frame.
    pub device_frame_missing: &'static str,
    pub section_devices: &'static str,
    pub section_devices_help: &'static str,
    pub setting_device_frame: &'static str,
    pub setting_device_frame_help: &'static str,
    pub setting_device_frame_keywords: &'static str,
    pub setting_xcode: &'static str,
    pub setting_xcode_help: &'static str,
    pub setting_xcode_keywords: &'static str,
    pub xcode_automatic: &'static str,
    pub choose_ellipsis: &'static str,
    pub reset_to_automatic: &'static str,
    pub xcode_checking: &'static str,
    /// Xcode's version and app, and how many device frames it installed.
    pub xcode_found: fn(&str, &str, usize) -> String,
    pub xcode_no_frames: fn(&str) -> String,
    pub xcode_not_xcode: fn(&str) -> String,
    pub xcode_missing: &'static str,

    // Notifications.
    pub thread_completed: &'static str,
    pub approval_needed: &'static str,
    pub input_needed: &'static str,
    pub thread_failed: &'static str,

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
    /// The Changes tab, and the View menu item that shows or hides it.
    pub changes: &'static str,
    pub whole_thread: &'static str,
    pub turn_number: fn(u64) -> String,
    pub latest_turn: fn(u64) -> String,
    pub files_changed: fn(u64) -> String,
    pub no_changes_yet: &'static str,
    pub nothing_changed: &'static str,
    pub loading_changes: &'static str,
    pub could_not_load_changes: fn(&str) -> String,
    pub diff_cut_short: &'static str,
    pub binary_file: &'static str,
    pub renamed_from: fn(&str) -> String,
    pub show_changes_tooltip: &'static str,
    pub choose_workspace: &'static str,
    pub choose_branch: &'static str,
    pub use_previous_worktree: &'static str,
    pub workspace_heading: &'static str,
    pub current_checkout: &'static str,
    pub local_checkout: &'static str,
    pub new_worktree: &'static str,
    pub previous_worktree: &'static str,
    pub previous_worktree_on: fn(&str) -> String,
    pub worktree_named: fn(&str) -> String,
    pub select_branch: &'static str,
    pub branch_from: fn(&str) -> String,
    pub search_branches: &'static str,
    pub create_branch: fn(&str) -> String,
    pub loading_branches: &'static str,
    pub no_matching_branches: &'static str,
    pub checked_out_in_worktree: &'static str,
    pub no_base_branch: &'static str,
    pub could_not_switch_branch: fn(&str) -> String,
    /// The Pull Request tab, and the View menu item that shows or hides it.
    pub pull_request: &'static str,
    pub pull_request_open: &'static str,
    pub pull_request_draft: &'static str,
    pub pull_request_closed: &'static str,
    pub pull_request_merged: &'static str,
    pub no_pull_request: &'static str,
    pub no_pull_request_body: &'static str,
    pub pull_request_not_read: &'static str,
    pub checks: &'static str,
    pub checks_passing: &'static str,
    pub checks_failing: &'static str,
    pub checks_pending: &'static str,
    /// Passed, failed, pending and skipped checks, leaving out the kinds
    /// there are none of.
    pub check_counts: fn(usize, usize, usize, usize) -> String,
    pub no_checks: &'static str,
    pub loading_checks: &'static str,
    pub could_not_load_checks: fn(&str) -> String,
    pub refresh_checks: &'static str,
    pub required_check: &'static str,
    pub review_approved: &'static str,
    pub review_changes_requested: &'static str,
    pub review_required: &'static str,
    pub open_pull_request_in_browser: &'static str,
    pub copy_pull_request_number: &'static str,
    pub show_pull_request_tooltip: fn(u64) -> String,
    /// The Thread menu item and the button that open the checkout dialog.
    pub checkout_pull_request: &'static str,
    pub checkout_pull_request_title: &'static str,
    pub checkout_pull_request_body: &'static str,
    pub checkout_pull_request_placeholder: &'static str,
    pub checkout_pull_request_invalid: &'static str,
    pub looking_up_pull_request: &'static str,
    pub could_not_find_pull_request: fn(&str) -> String,
    pub check_out_here: &'static str,
    pub check_out_in_new_worktree: &'static str,
    pub could_not_check_out_pull_request: fn(&str) -> String,
    pub not_on_pull_request_head: &'static str,
    // The Git actions of the thread on screen.
    pub git_commit: &'static str,
    pub git_commit_push: &'static str,
    pub git_commit_push_pr: &'static str,
    pub git_push: &'static str,
    pub git_push_pr: &'static str,
    pub git_create_pr: &'static str,
    pub git_pull: &'static str,
    pub git_sync: &'static str,
    pub git_publish: &'static str,
    pub git_more_actions: &'static str,
    pub git_busy: &'static str,
    pub git_no_status: &'static str,
    pub git_detached: &'static str,
    pub git_up_to_date: &'static str,
    pub git_nothing_to_push: &'static str,
    pub git_diverged: &'static str,
    pub git_behind: &'static str,
    pub git_no_remote: &'static str,
    pub commit_changes: &'static str,
    pub commit_changes_body: &'static str,
    pub commit_message_placeholder: &'static str,
    pub commit_on_new_branch: &'static str,
    pub pushes_to_default_branch: fn(&str) -> String,
    pub push_to_default_title: fn(&str) -> String,
    pub push_to_default_body: fn(&str) -> String,
    pub git_starting: &'static str,
    pub git_creating_branch: &'static str,
    pub git_committing: &'static str,
    pub git_pushing: &'static str,
    pub git_creating_pr: &'static str,
    pub git_running_hook: fn(&str) -> String,
    /// Why a step of a Git action failed. The error line says it failed.
    pub git_step_failed: fn(Option<ActionPhase>, &str) -> String,
    pub git_report: fn(&Summary) -> String,
    // The command palette and the file picker.
    pub menu_command_palette: &'static str,
    pub menu_go_to_file: &'static str,
    pub toggle_changes: &'static str,
    pub toggle_pull_request: &'static str,
    /// The debug tab that mirrors another app's window.
    #[cfg(all(target_os = "macos", debug_assertions))]
    pub mac_app: MacAppStrings,
    pub palette_placeholder: &'static str,
    pub palette_actions: &'static str,
    pub palette_recent_threads: &'static str,
    pub palette_threads: &'static str,
    pub palette_projects: &'static str,
    pub palette_no_results: &'static str,
    pub current_thread: &'static str,
    pub file_picker_placeholder: &'static str,
    pub searching_files: &'static str,
    pub no_matching_files: &'static str,
    pub no_files: &'static str,
    pub open_a_thread_for_files: &'static str,
    pub open_file: &'static str,
}

pub static EN: Strings = Strings {
    menu_quit: "Quit tern",
    menu_file: "File",
    menu_new_thread: "New Thread",
    menu_add_server: "Add Server…",
    menu_edit: "Edit",
    menu_find_thread: "Find Thread",
    undo_thread_action: "Undo Thread Action",
    menu_view: "View",
    toggle_sidebar: "Toggle Sidebar",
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
    notify_menu: "Notify When Threads Finish or Need You",
    show_status_bar: "Show Status Bar",
    menu_go: "Go",
    previous_thread: "Previous Thread",
    next_thread: "Next Thread",
    menu_thread: "Thread",
    pin_or_unpin: "Pin or Unpin",
    settle_or_unsettle: "Settle or Unsettle",
    regenerate_title: "Regenerate Title",
    send_next_queued: "Send Next Queued Message Now",
    choose_model: "Choose Model",
    choose_permissions: "Choose Permissions",
    suggest_next_prompt: "Suggest Next Prompt",

    new_thread_in: |project| format!("New thread in {project}"),
    add_project: "Add project",
    add_project_prompt: "Add",
    folder_up: "Enclosing folder",
    folder_path_hint: "Type a path that starts with / or ~/.",
    no_folders: "No folders here.",

    connect_heading: "Connect to a server",
    add_server_heading: "Add a server",
    connect_help: "Run `t3 pair` on the machine the server runs on, then paste the pairing link it prints. A server address and a code work too.",
    server_placeholder: "Server, such as 127.0.0.1:3773",
    code_placeholder: "Pairing link or code",
    connect: "Connect",
    connecting: "Connecting…",
    connected_but_unsaved: |error| format!("Connected, but could not save it: {error}"),
    session_rejected: "The server no longer accepts this session. Pair again.",
    server_session_rejected: |name| {
        format!("{name} no longer accepts this session, so it was removed. Pair again to use it.")
    },
    session_unreadable: |error| {
        format!(
            "Could not read the saved session from the Keychain: {error}. Pair again to connect."
        )
    },
    pairing_error: PairingError::to_string,

    search_placeholder: "Search threads",
    no_archived_threads: "No archived threads.",
    no_thread_matches: "No thread matches.",
    archived_threads: "Archived threads",
    back_to_threads: "Back to threads",
    pinned: "Pinned",
    snoozed: "Snoozed",
    settled: "Settled",
    in_messages: "In messages",
    status_setting_up: "Setting up",
    status_working: "Working",
    status_waiting: "Waiting",
    status_approval: "Approval",
    status_input: "Input",
    status_failed: "Failed",
    status_done: "Done",
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}s"),
        Elapsed::Minutes(minutes) => format!("{minutes}m"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}h {minutes}m"),
    },
    ago: |ago| match ago {
        Ago::Now => "now".into(),
        Ago::Minutes(minutes) => format!("{minutes}m"),
        Ago::Hours(hours) => format!("{hours}h"),
        Ago::Days(days) => format!("{days}d"),
    },
    usage_limits: "Usage Limits",
    grouping: "Grouping",
    grouping_global: |mode| format!("Default ({mode})"),
    section_sidebar: "Sidebar",
    section_sidebar_help: "Thread cards, groups and their order",
    setting_working_shelf: "Working shelf",
    setting_working_shelf_help: "Show threads at work as cards at the top. They return to their group when they need you.",
    setting_working_shelf_keywords: "working running shelf cards",
    setting_grouping: "Project grouping",
    setting_grouping_help: "Which projects share a group. A project's menu can set its own.",
    setting_grouping_keywords: "group repository worktree folder",
    grouping_repository: "By repository",
    grouping_repository_path: "By repository path",
    grouping_separate: "Keep separate",
    setting_project_order: "Project order",
    setting_project_order_help: "How the project groups are ordered.",
    setting_project_order_keywords: "sort projects groups",
    setting_thread_order: "Thread order",
    setting_thread_order_help: "How the threads in a group are ordered.",
    setting_thread_order_keywords: "sort threads",
    order_last_message: "Last user message",
    order_created: "Created at",
    row_item_title: "Thread title",
    row_item_project_icon: "Project icon",
    row_item_project_name: "Project name",
    row_item_environment: "Machine",
    row_item_branch: "Branch",
    row_item_pull_request: "Pull request",
    row_item_provider: "Provider",
    row_item_time: "Time and status",
    setting_row_item_help: "Which line of a thread card shows it.",
    setting_row_item_keywords: "sidebar thread rows card layout line",
    row_line_top: "Top",
    row_line_middle: "Middle",
    row_line_bottom: "Bottom",
    row_line_hidden: "Hidden",
    new_thread: "New thread",
    not_connected: "Not connected",
    connected: "Connected",
    loading_threads: "Loading threads…",
    disconnected_retrying: |reason| format!("Disconnected, retrying. {reason}"),
    add_server: "Add server",
    remove_server: "Remove server…",
    dismiss: "Dismiss",
    could_not_do_that: |error| format!("Could not do that: {error}"),
    could_not_open: |path, error| format!("Could not open {path}: {error}"),
    title_kept: "Title kept: the current one already fits.",
    title_failed: |reason| {
        format!(
            "Could not regenerate the title: {}",
            reason.unwrap_or("Title generation failed.")
        )
    },
    undo_notice: |action, count| {
        let done = match action {
            Action::Settled => "Settled",
            Action::Snoozed => "Snoozed",
            Action::Unpinned => "Unpinned",
            Action::Archived => "Archived",
        };
        let threads = if count == 1 { "thread" } else { "threads" };
        format!("{done} {count} {threads}")
    },
    undo_with_shortcut: "⌘Z to undo",
    no_model_to_start_with: "no thread on this server names a model to start with yet",
    no_machine_to_reference: "This server did not say which machine it is, so the thread cannot be referenced from another project.",
    device: "Device",

    pin: "Pin",
    unpin: "Unpin",
    move_up: "Move Up",
    move_down: "Move Down",
    settle: "Settle",
    unsettle: "Unsettle",
    wake: "Wake",
    snooze: "Snooze",
    move_to_project: "Move to Project",
    mark_unread: "Mark as unread",
    rename: "Rename…",
    archive: "Archive",
    restore: "Restore",
    delete_ellipsis: "Delete…",
    remove_ellipsis: "Remove…",
    copy_title: "Title",
    copy_thread_id: "Thread ID",
    copy_session_id: "Provider Session ID",
    copy_folder_path: "Folder Path",
    copy_path: "Copy Path",
    mark_read: "Mark as read",
    reveal_in_finder: "Reveal in Finder",
    mute_notifications: "Mute Notifications",
    threads_selected: |count| format!("{count} threads selected"),
    mark_read_count: |count| format!("Mark {count} as Read"),
    mark_unread_count: |count| format!("Mark {count} as Unread"),
    settle_count: |count| format!("Settle {count}"),
    archive_count: |count| format!("Archive {count}"),
    clear_selection: "Clear Selection",
    copy_as_markdown: "Copy as Markdown",
    copy_selection: "Copy Selection",
    rewind_ellipsis: "Rewind…",
    link_open_in_tern: "Open in tern",
    link_open_in_finder: "Reveal in Finder",
    link_open_in_browser: "Open in Browser",
    copy_link: "Copy Link",
    copy_relative_path: "Copy Relative Path",
    copy_command: "Copy Command",
    copy_output: "Copy Output",
    copy_path_with_line: "Copy Path with Line",
    open_with_default_app: "Open with Default App",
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

    composer_placeholder: "Ask anything. Shift+Enter adds a line.",
    start_thread_in: |project| format!("Send a message to start a thread in {project}."),
    thread_not_loaded: "This thread could not be loaded.",
    no_messages_yet: "No messages yet.",
    loading_earlier: "Loading earlier messages…",
    load_earlier: "Load earlier messages",
    earlier_failed: |reason| format!("Earlier messages did not load. {reason}"),
    working: "Working…",
    stopping: "Stopping…",
    stop: "Stop",
    attached: |names| format!("Attached {names}"),
    rewind_tooltip: "Go back to before this message",
    copy: "Copy",
    copy_tooltip: "Copy this answer as Markdown",
    fork: "Fork",
    fork_tooltip: "Start a new thread from this answer",
    plan: "Plan",
    loading_output: "Loading output…",
    loading: "Loading…",
    stop_before_rewinding: "Stop the run before rewinding.",
    rewind_title: "Rewind to before this message?",
    rewind_body: "The messages from here on leave the conversation, and this one goes back into the composer.",
    rewind_conversation_and_files: "Rewind Conversation and Files",
    rewind_conversation: "Rewind Conversation",
    nothing_to_rewind: "There is nothing to rewind to here anymore.",

    attach: "Attach",
    attach_tooltip: "Attach images or files",
    send: "Send",
    suggested: |text| format!("Suggested: {text}"),
    suggestion_keys: "→ to use, Esc to dismiss",
    could_not_send: |reason| format!("Could not send: {reason}"),
    could_not_read: |name, error| format!("{name}: {error}"),
    attach_error: AttachError::to_string,
    model: "Model",
    choose_a_model: "Choose a model",
    plan_tooltip: "Plan before acting",
    context: "Context",
    context_label: |used, window, percent| {
        format!("Context {used} of {window} tokens, {percent}% used")
    },
    context_input: "Input",
    context_cached_input: "Cached input",
    context_output: "Output",
    context_reasoning: "Reasoning",
    context_auto_compacts: |percent| format!("Auto-compacts at {percent}%"),
    context_cache_expires: |minutes| format!("Cache expires in {}", duration_en(minutes)),
    context_cache_expired: "Cache expired",
    context_after_compaction: "Measured after the last compaction.",

    edit_queued_message: "Edit queued message",
    queued_paused: "Queued, paused after the stop",
    queued_waiting: "Queued, sent when the run ends",
    resume: "Resume",
    resume_tooltip: "Send the queued messages",
    send_now: "Send now",
    send_now_tooltip: "Send this message into the run under way",
    edit: "Edit",
    edit_tooltip: "Change this message before it is sent",
    cancel_queued_tooltip: "Drop this message before it is sent",

    own_answer_placeholder: "Or type your own answer",
    choose_any: |header| format!("{header} · Choose any"),
    submit_answers: "Submit answers",
    provider_gone: "Provider process is gone. Interrupt or restart the run to respond.",
    question_title: "Question",
    command_approval: ("Command approval", "Command"),
    file_change_approval: ("File change approval", "File change"),
    file_read_approval: ("File read approval", "File to read"),
    permission_approval: ("App permission approval", "Permission request"),
    app_access_approval: ("App access approval", "App access request"),
    other_approval: ("Approval", "Request"),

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
    section_notifications: "Notifications",
    section_notifications_help: "Alerts when a thread finishes or needs you",
    section_ai: "AI",
    section_ai_help: "What the server suggests",
    section_shortcuts: "Shortcuts",
    section_shortcuts_help: "tern's keyboard shortcuts",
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
    setting_notifications: "Notifications",
    setting_notifications_help: "Tell me when a thread finishes or needs me while tern is in the background.",
    setting_notifications_keywords: "alert banner",
    setting_suggestions: "Suggest next prompt",
    setting_suggestions_help: "Let the server guess the next prompt after a turn. This is saved on the server.",
    setting_suggestions_unknown: "Shown once the server sends its settings.",
    setting_suggestions_keywords: "prompt suggestion",
    jump_to_thread: "Open Threads 1 to 9 in the List",

    close: "Close",
    file_line: |line| format!("line {line}"),
    file_line_cut_short: |line| format!("line {line}, cut short by the server"),
    cut_short: "cut short by the server",
    home: "Home",
    rotate: "Rotate",
    fold: "Fold",
    unfold: "Unfold",
    device_frame: "Frame",
    show_device_frame: "Show Device Frame",
    choose_xcode: "Choose Xcode…",
    device_frame_missing: "No device frame: Xcode's frame for this device was not found",
    section_devices: "Devices",
    section_devices_help: "Simulators in the device panel",
    setting_device_frame: "Device frame",
    setting_device_frame_help: "Draw the device's bezel around the simulator's screen, from the device frames Xcode installs.",
    setting_device_frame_keywords: "bezel chrome simulator",
    setting_xcode: "Xcode",
    setting_xcode_help: "The Xcode device frames come from. Automatic uses the one xcode-select chose.",
    setting_xcode_keywords: "xcode-select developer dir path simulator frame",
    xcode_automatic: "Automatic",
    choose_ellipsis: "Choose…",
    reset_to_automatic: "Reset to Automatic",
    xcode_checking: "Looking for Xcode…",
    xcode_found: |version, app, frames| {
        let frames = if frames == 1 {
            "1 device frame".to_owned()
        } else {
            format!("{frames} device frames")
        };
        format!("Xcode {version} at {app}, {frames}")
    },
    xcode_no_frames: |app| {
        format!(
            "{app} has installed no device frames. Open Xcode once to install its simulator components."
        )
    },
    xcode_not_xcode: |path| format!("{path} is not an Xcode app."),
    xcode_missing: "No Xcode found. Choose one to draw device frames.",

    thread_completed: "Thread completed",
    approval_needed: "Approval needed",
    input_needed: "Input needed",
    thread_failed: "Thread failed",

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
        Some(expires) => format!("{label}, {count} left, expires in {expires}"),
        None => format!("{label}, {count} left"),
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
    changes: "Changes",
    whole_thread: "Whole thread",
    turn_number: |turn| format!("Turn {turn}"),
    latest_turn: |turn| format!("Turn {turn}, latest"),
    files_changed: |count| match count {
        1 => "1 file changed".to_owned(),
        count => format!("{count} files changed"),
    },
    no_changes_yet: "No changes yet. They show here once a turn ends.",
    nothing_changed: "Nothing changed here.",
    loading_changes: "Loading changes…",
    could_not_load_changes: |error| format!("Could not load the changes: {error}"),
    diff_cut_short: "The server cut this diff short, so later files are missing.",
    binary_file: "Binary file, not shown.",
    renamed_from: |path| format!("renamed from {path}"),
    show_changes_tooltip: "Show these changes",
    choose_workspace: "Choose Workspace",
    choose_branch: "Choose Branch",
    use_previous_worktree: "Use Previous Worktree",
    workspace_heading: "Workspace",
    current_checkout: "Current checkout",
    local_checkout: "Local checkout",
    new_worktree: "New worktree",
    previous_worktree: "Previous worktree",
    previous_worktree_on: |branch| format!("Previous worktree ({branch})"),
    worktree_named: |name| format!("Worktree {name}"),
    select_branch: "Select branch",
    branch_from: |branch| format!("From {branch}"),
    search_branches: "Search or create a branch",
    create_branch: |name| format!("Create branch “{name}”"),
    loading_branches: "Loading branches…",
    no_matching_branches: "No matching branches",
    checked_out_in_worktree: "in a worktree",
    no_base_branch: "choose a branch for the new worktree to start from",
    could_not_switch_branch: |reason| format!("Could not switch branches: {reason}"),
    pull_request: "Pull Request",
    pull_request_open: "Open",
    pull_request_draft: "Draft",
    pull_request_closed: "Closed",
    pull_request_merged: "Merged",
    no_pull_request: "No pull request",
    no_pull_request_body: "This thread has no linked pull request.",
    pull_request_not_read: "Not read from the host yet.",
    checks: "Checks",
    checks_passing: "All checks have passed",
    checks_failing: "Some checks were not successful",
    checks_pending: "Some checks haven't completed yet",
    check_counts: |passed, failed, pending, skipped| {
        [
            (failed, "failed"),
            (pending, "pending"),
            (passed, "passed"),
            (skipped, "skipped"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, kind)| format!("{count} {kind}"))
        .collect::<Vec<_>>()
        .join(", ")
    },
    no_checks: "No checks reported.",
    loading_checks: "Loading checks…",
    could_not_load_checks: |error| format!("Could not load the checks: {error}"),
    refresh_checks: "Refresh checks",
    required_check: "Required",
    review_approved: "Approved",
    review_changes_requested: "Changes requested",
    review_required: "Awaiting review",
    open_pull_request_in_browser: "Open in Browser",
    copy_pull_request_number: "Copy Pull Request Number",
    show_pull_request_tooltip: |number| format!("Show pull request #{number}"),
    checkout_pull_request: "Open Pull Request in New Thread…",
    checkout_pull_request_title: "Check out a pull request",
    checkout_pull_request_body: "Look up a pull request, then start a thread on its branch in the project's folder or in a new worktree.",
    checkout_pull_request_placeholder: "PR URL, checkout command, #42 or owner/repo#42",
    checkout_pull_request_invalid: "Use a pull request URL, a checkout command, 123, #123 or owner/repo#123.",
    looking_up_pull_request: "Looking it up…",
    could_not_find_pull_request: |error| format!("Could not find the pull request: {error}"),
    check_out_here: "Check Out Here",
    check_out_in_new_worktree: "New Worktree",
    could_not_check_out_pull_request: |error| {
        format!("Could not check out the pull request: {error}")
    },
    not_on_pull_request_head: "Local work kept the worktree off the pull request's latest commit.",
    git_commit: "Commit",
    git_commit_push: "Commit & push",
    git_commit_push_pr: "Commit, push & PR",
    git_push: "Push",
    git_push_pr: "Push & create PR",
    git_create_pr: "Create PR",
    git_pull: "Pull",
    git_sync: "Sync branch",
    git_publish: "Publish repository",
    git_more_actions: "More Git actions",
    git_busy: "A Git action is running.",
    git_no_status: "Reading the repository.",
    git_detached: "No branch is checked out. Check one out first.",
    git_up_to_date: "The branch is up to date.",
    git_nothing_to_push: "There are no local commits to push.",
    git_diverged: "The branch has diverged from its remote. Rebase or merge first.",
    git_behind: "The remote has new commits. Pull or rebase first.",
    git_no_remote: "Add a remote, such as origin, to push.",
    commit_changes: "Commit changes",
    commit_changes_body: "Leave the message blank to have one written for you.",
    commit_message_placeholder: "Commit message",
    commit_on_new_branch: "Commit on a new branch",
    pushes_to_default_branch: |branch| {
        format!(
            "This pushes to {branch}, the default branch. Commit on a new branch to leave it as it is."
        )
    },
    push_to_default_title: |branch| format!("Push to {branch}?"),
    push_to_default_body: |branch| {
        format!("This pushes the local commits on {branch}, the default branch.")
    },
    git_starting: "Starting…",
    git_creating_branch: "Creating a branch…",
    git_committing: "Committing…",
    git_pushing: "Pushing…",
    git_creating_pr: "Creating the PR…",
    git_running_hook: |hook| format!("Running {hook}…"),
    git_step_failed: |phase, error| {
        let step = match phase {
            Some(ActionPhase::Branch) => "Creating a branch",
            Some(ActionPhase::Commit) => "Commit",
            Some(ActionPhase::Push) => "Push",
            Some(ActionPhase::Pr) => "Creating the PR",
            None => "Git action",
        };
        format!("{step}: {error}")
    },
    git_report: |summary| {
        let mut parts = Vec::new();
        if let Some(branch) = &summary.branch {
            parts.push(format!("Created {branch}"));
        }
        if let Some(commit) = &summary.commit {
            parts.push(format!("Committed {commit}"));
        }
        if let Some(remote) = &summary.pushed_to {
            parts.push(format!("Pushed to {remote}"));
        }
        if let Some(pr) = &summary.pull_request {
            let verb = if pr.created { "Created" } else { "Found" };
            parts.push(match pr.number {
                Some(number) => format!("{verb} PR #{number}"),
                None => format!("{verb} the PR"),
            });
        }
        if parts.is_empty() {
            "Nothing to do".to_owned()
        } else {
            parts.join(", ")
        }
    },

    menu_command_palette: "Command Palette…",
    menu_go_to_file: "Go to File…",
    toggle_changes: "Toggle Changes",
    toggle_pull_request: "Toggle Pull Request",
    #[cfg(all(target_os = "macos", debug_assertions))]
    mac_app: MacAppStrings {
        tab: "Mac App",
        toggle: "Toggle Mac App Mirror",
        hint: "Pick a window to mirror. Clicks and keys go to that app alone, without moving the pointer or taking focus.",
        no_windows: "No windows of other apps are on screen.",
        windows: "Windows",
        refresh: "Refresh",
    },
    palette_placeholder: "Search commands, projects, and threads…",
    palette_actions: "Actions",
    palette_recent_threads: "Recent threads",
    palette_threads: "Threads",
    palette_projects: "Projects",
    palette_no_results: "No matching results.",
    current_thread: "Current thread",
    file_picker_placeholder: "Search files…",
    searching_files: "Searching files…",
    no_matching_files: "No matching files.",
    no_files: "No files found.",
    open_a_thread_for_files: "Open a thread to search its project's files.",
    open_file: "Open",
};

pub static KO: Strings = Strings {
    menu_quit: "tern 종료",
    menu_file: "파일",
    menu_new_thread: "새 스레드",
    menu_add_server: "서버 추가…",
    menu_edit: "편집",
    menu_find_thread: "스레드 찾기",
    undo_thread_action: "스레드 작업 실행 취소",
    menu_view: "보기",
    toggle_sidebar: "사이드바 보기 전환",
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
    notify_menu: "스레드가 끝나거나 응답이 필요하면 알림",
    show_status_bar: "상태 표시줄 표시",
    menu_go: "이동",
    previous_thread: "이전 스레드",
    next_thread: "다음 스레드",
    menu_thread: "스레드",
    pin_or_unpin: "고정 또는 고정 해제",
    settle_or_unsettle: "완료 표시 또는 해제",
    regenerate_title: "제목 다시 만들기",
    send_next_queued: "대기 중인 다음 메시지 지금 보내기",
    choose_model: "모델 선택",
    choose_permissions: "권한 선택",
    suggest_next_prompt: "다음 프롬프트 제안",

    new_thread_in: |project| format!("{project}에 새 스레드"),
    add_project: "프로젝트 추가",
    add_project_prompt: "추가",
    folder_up: "상위 폴더",
    folder_path_hint: "/ 또는 ~/로 시작하는 경로를 입력하세요.",
    no_folders: "폴더가 없습니다.",

    connect_heading: "서버에 연결",
    add_server_heading: "서버 추가",
    connect_help: "서버가 실행 중인 컴퓨터에서 `t3 pair`를 실행하고, 출력된 페어링 링크를 붙여 넣으세요. 서버 주소와 코드로도 연결할 수 있어요.",
    server_placeholder: "서버 (예: 127.0.0.1:3773)",
    code_placeholder: "페어링 링크 또는 코드",
    connect: "연결",
    connecting: "연결 중…",
    connected_but_unsaved: |error| format!("연결했지만 저장하지 못했어요: {error}"),
    session_rejected: "서버가 더 이상 이 세션을 받지 않아요. 다시 페어링하세요.",
    server_session_rejected: |name| {
        format!(
            "“{name}” 서버가 더 이상 이 세션을 받지 않아 제거했어요. 다시 쓰려면 다시 페어링하세요."
        )
    },
    session_unreadable: |error| {
        format!("키체인에서 저장된 세션을 읽지 못했어요: {error}. 다시 페어링하면 연결돼요.")
    },
    pairing_error: |error| match error {
        PairingError::NoServer => "서버 주소를 입력하세요".to_owned(),
        PairingError::NoCode => "페어링 코드나 링크를 입력하세요".to_owned(),
        PairingError::BadServer(server) => format!("“{server}”은(는) 서버 주소가 아니에요"),
        PairingError::Expired => {
            "서버가 페어링 코드를 거부했어요: 틀렸거나, 이미 썼거나, 만료된 코드예요".to_owned()
        }
        PairingError::Refused(reason) => format!("서버가 페어링 코드를 거부했어요: {reason}"),
        PairingError::Unreachable(reason) => format!("서버에 연결할 수 없어요: {reason}"),
    },

    search_placeholder: "스레드 검색",
    no_archived_threads: "보관된 스레드가 없어요.",
    no_thread_matches: "일치하는 스레드가 없어요.",
    archived_threads: "보관된 스레드",
    back_to_threads: "스레드로 돌아가기",
    pinned: "고정됨",
    snoozed: "미뤄 둠",
    settled: "완료됨",
    in_messages: "메시지에서 찾음",
    status_setting_up: "준비 중",
    status_working: "작업 중",
    status_waiting: "대기 중",
    status_approval: "승인",
    status_input: "입력",
    status_failed: "실패",
    status_done: "완료",
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}초"),
        Elapsed::Minutes(minutes) => format!("{minutes}분"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}시간 {minutes}분"),
    },
    ago: |ago| match ago {
        Ago::Now => "지금".into(),
        Ago::Minutes(minutes) => format!("{minutes}분"),
        Ago::Hours(hours) => format!("{hours}시간"),
        Ago::Days(days) => format!("{days}일"),
    },
    usage_limits: "사용량 한도",
    grouping: "묶는 방식",
    grouping_global: |mode| format!("기본값 ({mode})"),
    section_sidebar: "사이드바",
    section_sidebar_help: "스레드 카드, 그룹과 그 순서",
    setting_working_shelf: "작업 중 선반",
    setting_working_shelf_help: "작업 중인 스레드를 맨 위에 카드로 보여요. 확인할 일이 생기면 그룹으로 돌아가요.",
    setting_working_shelf_keywords: "작업 실행 선반 카드 working",
    setting_grouping: "프로젝트 묶기",
    setting_grouping_help: "어떤 프로젝트를 한 그룹으로 묶을지 정해요. 프로젝트 메뉴에서 따로 정할 수도 있어요.",
    setting_grouping_keywords: "그룹 저장소 워크트리 폴더 group",
    grouping_repository: "저장소별",
    grouping_repository_path: "저장소 경로별",
    grouping_separate: "따로",
    setting_project_order: "프로젝트 순서",
    setting_project_order_help: "프로젝트 그룹을 늘어놓는 순서예요.",
    setting_project_order_keywords: "정렬 프로젝트 그룹 sort",
    setting_thread_order: "스레드 순서",
    setting_thread_order_help: "그룹 안의 스레드를 늘어놓는 순서예요.",
    setting_thread_order_keywords: "정렬 스레드 sort",
    order_last_message: "마지막 사용자 메시지",
    order_created: "만든 시각",
    row_item_title: "스레드 제목",
    row_item_project_icon: "프로젝트 아이콘",
    row_item_project_name: "프로젝트 이름",
    row_item_environment: "머신",
    row_item_branch: "브랜치",
    row_item_pull_request: "풀 리퀘스트",
    row_item_provider: "공급자",
    row_item_time: "시간과 상태",
    setting_row_item_help: "스레드 카드의 어느 줄에 보일지 정해요.",
    setting_row_item_keywords: "사이드바 스레드 행 카드 줄 레이아웃",
    row_line_top: "위",
    row_line_middle: "가운데",
    row_line_bottom: "아래",
    row_line_hidden: "숨김",
    new_thread: "새 스레드",
    not_connected: "연결 안 됨",
    connected: "연결됨",
    loading_threads: "스레드 불러오는 중…",
    disconnected_retrying: |reason| format!("연결이 끊겨 다시 시도하는 중이에요. {reason}"),
    add_server: "서버 추가",
    remove_server: "서버 제거…",
    dismiss: "닫기",
    could_not_do_that: |error| format!("실행하지 못했어요: {error}"),
    could_not_open: |path, error| format!("{path}을(를) 열지 못했어요: {error}"),
    title_kept: "제목을 유지했어요. 지금 제목이 이미 잘 맞아요.",
    title_failed: |reason| match reason {
        Some(reason) => format!("제목을 다시 만들지 못했어요: {reason}"),
        None => "제목을 다시 만들지 못했어요.".to_owned(),
    },
    undo_notice: |action, count| {
        let done = match action {
            Action::Settled => "완료로 표시했어요",
            Action::Snoozed => "미뤘어요",
            Action::Unpinned => "고정 해제했어요",
            Action::Archived => "보관했어요",
        };
        format!("스레드 {count}개를 {done}")
    },
    undo_with_shortcut: "⌘Z로 실행 취소",
    no_model_to_start_with: "이 서버에는 아직 시작할 모델을 정한 스레드가 없어요",
    no_machine_to_reference: "이 서버가 어떤 컴퓨터인지 알려 주지 않아서, 다른 프로젝트에서 이 스레드를 참조할 수 없어요.",
    device: "기기",

    pin: "고정",
    unpin: "고정 해제",
    move_up: "위로 이동",
    move_down: "아래로 이동",
    settle: "완료로 표시",
    unsettle: "완료 해제",
    wake: "미루기 해제",
    snooze: "미루기",
    move_to_project: "프로젝트로 이동",
    mark_unread: "읽지 않음으로 표시",
    rename: "이름 변경…",
    archive: "보관",
    restore: "복원",
    delete_ellipsis: "삭제…",
    remove_ellipsis: "제거…",
    copy_title: "제목",
    copy_thread_id: "스레드 ID",
    copy_session_id: "Provider 세션 ID",
    copy_folder_path: "폴더 경로",
    copy_path: "경로 복사",
    mark_read: "읽음으로 표시",
    reveal_in_finder: "Finder에서 보기",
    mute_notifications: "알림 끄기",
    threads_selected: |count| format!("스레드 {count}개 선택됨"),
    mark_read_count: |count| format!("{count}개 읽음으로 표시"),
    mark_unread_count: |count| format!("{count}개 읽지 않음으로 표시"),
    settle_count: |count| format!("{count}개 완료로 표시"),
    archive_count: |count| format!("{count}개 보관"),
    clear_selection: "선택 해제",
    copy_as_markdown: "Markdown으로 복사",
    copy_selection: "선택한 텍스트 복사",
    rewind_ellipsis: "되감기…",
    link_open_in_tern: "tern에서 열기",
    link_open_in_finder: "Finder에서 보기",
    link_open_in_browser: "브라우저에서 열기",
    copy_link: "링크 복사",
    copy_relative_path: "상대 경로 복사",
    copy_command: "명령 복사",
    copy_output: "출력 복사",
    copy_path_with_line: "줄 번호와 함께 경로 복사",
    open_with_default_app: "기본 앱으로 열기",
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
            "tern이 “{name}” 서버의 세션을 잊고 더 이상 연결하지 않아요. 프로젝트와 스레드는 서버에 그대로 남고, 다시 쓰려면 다시 페어링하면 돼요."
        )
    },
    remove_project_body: |title| {
        format!(
            "“{title}” 프로젝트와 그 스레드가 서버에서 제거돼요. 폴더는 디스크에 그대로 남아요."
        )
    },
    remove: "제거",
    delete_thread_title: "스레드를 삭제할까요?",
    delete_thread_body: |title| format!("“{title}” 스레드와 그 기록이 삭제돼요. 되돌릴 수 없어요."),
    delete: "삭제",

    add_a_project: "프로젝트를 추가하면 그 안에서 스레드를 시작할 수 있어요.",
    no_threads_yet: "이 서버에는 아직 스레드가 없어요. 프로젝트 옆의 +를 눌러 시작하세요.",
    select_a_thread: "스레드를 선택하세요.",

    composer_placeholder: "무엇이든 물어보세요. Shift+Enter로 줄을 바꿔요.",
    start_thread_in: |project| format!("메시지를 보내 {project}에서 스레드를 시작하세요."),
    thread_not_loaded: "이 스레드를 불러오지 못했어요.",
    no_messages_yet: "아직 메시지가 없어요.",
    loading_earlier: "이전 메시지를 불러오는 중…",
    load_earlier: "이전 메시지 불러오기",
    earlier_failed: |reason| format!("이전 메시지를 불러오지 못했어요. {reason}"),
    working: "작업 중…",
    stopping: "멈추는 중…",
    stop: "중지",
    attached: |names| format!("첨부: {names}"),
    rewind_tooltip: "이 메시지 전으로 돌아가기",
    copy: "복사",
    copy_tooltip: "이 답변을 Markdown으로 복사",
    fork: "분기",
    fork_tooltip: "이 답변에서 새 스레드 시작",
    plan: "계획",
    loading_output: "출력 불러오는 중…",
    loading: "불러오는 중…",
    stop_before_rewinding: "되감기 전에 실행을 멈추세요.",
    rewind_title: "이 메시지 전으로 되감을까요?",
    rewind_body: "여기부터의 메시지는 대화에서 빠지고, 이 메시지는 입력창으로 돌아가요.",
    rewind_conversation_and_files: "대화와 파일 되감기",
    rewind_conversation: "대화 되감기",
    nothing_to_rewind: "여기서는 더 이상 되감을 곳이 없어요.",

    attach: "첨부",
    attach_tooltip: "이미지나 파일 첨부",
    send: "보내기",
    suggested: |text| format!("제안: {text}"),
    suggestion_keys: "→ 키로 사용, Esc로 닫기",
    could_not_send: |reason| format!("보내지 못했어요: {reason}"),
    could_not_read: |name, error| format!("{name}: {error}"),
    attach_error: |error| match error {
        AttachError::TooLarge(name) => {
            format!("{name}은(는) 10 MiB보다 커요. 이미지는 10 MiB까지예요")
        }
        AttachError::FileTooLarge(name) => format!("{name}은(는) 50 MiB보다 커요"),
        AttachError::Empty(name) => format!("{name}은(는) 빈 파일이에요"),
        AttachError::TooMany => "메시지 하나에 첨부는 100개까지예요".to_owned(),
        AttachError::TooMuch => "메시지 하나에 이미지는 모두 합쳐 80 MiB까지예요".to_owned(),
    },
    model: "모델",
    choose_a_model: "모델 선택",
    plan_tooltip: "실행 전에 계획 세우기",
    context: "컨텍스트",
    context_label: |used, window, percent| {
        format!("컨텍스트 {window} 토큰 중 {used} 사용, {percent}%")
    },
    context_input: "입력",
    context_cached_input: "캐시된 입력",
    context_output: "출력",
    context_reasoning: "추론",
    context_auto_compacts: |percent| format!("{percent}%에서 자동 압축"),
    context_cache_expires: |minutes| format!("캐시 {} 후 만료", duration_ko(minutes)),
    context_cache_expired: "캐시 만료됨",
    context_after_compaction: "마지막 압축 직후에 잰 값이에요.",

    edit_queued_message: "대기 중인 메시지 편집",
    queued_paused: "대기 중, 중지 후 멈춤",
    queued_waiting: "대기 중, 실행이 끝나면 보내요",
    resume: "재개",
    resume_tooltip: "대기 중인 메시지 보내기",
    send_now: "지금 보내기",
    send_now_tooltip: "진행 중인 실행에 이 메시지 보내기",
    edit: "편집",
    edit_tooltip: "보내기 전에 이 메시지 바꾸기",
    cancel_queued_tooltip: "보내기 전에 이 메시지 버리기",

    own_answer_placeholder: "또는 직접 답을 입력하세요",
    choose_any: |header| format!("{header} · 여러 개 선택 가능"),
    submit_answers: "답변 제출",
    provider_gone: "제공자 프로세스가 사라졌어요. 응답하려면 실행을 중단하거나 다시 시작하세요.",
    question_title: "질문",
    command_approval: ("명령 승인", "명령"),
    file_change_approval: ("파일 변경 승인", "파일 변경"),
    file_read_approval: ("파일 읽기 승인", "읽을 파일"),
    permission_approval: ("앱 권한 승인", "권한 요청"),
    app_access_approval: ("앱 접근 승인", "앱 접근 요청"),
    other_approval: ("승인", "요청"),

    menu_settings: "설정…",
    settings_title: "설정",
    back_to_app: "앱으로 돌아가기",
    settings_search: "설정 검색",
    no_settings_found: |query| format!("“{query}”에 해당하는 설정이 없어요"),
    group_general: "일반",
    group_server: "서버",
    group_help: "도움말",
    section_appearance: "모양",
    section_appearance_help: "테마, 언어, 대화 폭, 글자 크기",
    section_files: "파일",
    section_files_help: "대화에 나온 파일을 여는 곳",
    section_notifications: "알림",
    section_notifications_help: "스레드가 끝나거나 응답이 필요할 때 알림",
    section_ai: "AI",
    section_ai_help: "서버의 제안",
    section_shortcuts: "단축키",
    section_shortcuts_help: "tern의 키보드 단축키",
    setting_theme: "테마",
    setting_theme_help: "밝게 또는 어둡게, 아니면 macOS 설정을 따라요.",
    setting_theme_keywords: "모양 모드 색 다크 라이트 theme",
    setting_language: "언어",
    setting_language_help: "tern이 쓰는 글의 언어예요.",
    setting_language_keywords: "한국어 영어 language",
    setting_chat_width: "대화 폭",
    setting_chat_width_help: "큰 창에서 메시지와 입력창이 넓어질 수 있는 폭이에요.",
    setting_chat_width_keywords: "너비 넓게 좁게 width",
    chat_width_comfortable: "편안하게",
    chat_width_wide: "넓게",
    chat_width_full: "전체",
    setting_text_size: "글자 크기",
    setting_text_size_help: "tern의 글자 크기예요. 간격과 대화 폭도 함께 커져요.",
    setting_text_size_keywords: "폰트 글꼴 확대 font",
    text_size_choice: |pixels, default| {
        if default {
            format!("{pixels}px (기본)")
        } else {
            format!("{pixels}px")
        }
    },
    setting_status_bar: "상태 표시줄",
    setting_status_bar_help: "창 아래쪽에 프로바이더별 사용량 한도를 보여 줘요.",
    setting_status_bar_keywords: "사용량 한도 usage limit",
    setting_open_files: "파일 열기",
    setting_open_files_help: "대화에 나온 파일을 여는 곳이에요.",
    setting_open_files_keywords: "뷰어 Finder 브라우저 앱",
    setting_notifications: "알림",
    setting_notifications_help: "tern이 뒤에 있을 때 스레드가 끝나거나 응답이 필요하면 알려 줘요.",
    setting_notifications_keywords: "배너 notification",
    setting_suggestions: "다음 프롬프트 제안",
    setting_suggestions_help: "턴이 끝나면 서버가 다음 프롬프트를 추측해요. 이 설정은 서버에 저장돼요.",
    setting_suggestions_unknown: "서버가 설정을 보내면 표시돼요.",
    setting_suggestions_keywords: "추천 prompt",
    jump_to_thread: "목록의 1~9번째 스레드 열기",

    close: "닫기",
    file_line: |line| format!("{line}행"),
    file_line_cut_short: |line| format!("{line}행, 서버가 일부만 보냄"),
    cut_short: "서버가 일부만 보냄",
    home: "홈",
    rotate: "회전",
    fold: "접기",
    unfold: "펼치기",
    device_frame: "프레임",
    show_device_frame: "기기 프레임 표시",
    choose_xcode: "Xcode 선택…",
    device_frame_missing: "기기 프레임 없음: 이 기기의 Xcode 프레임을 찾지 못했어요",
    section_devices: "기기",
    section_devices_help: "기기 패널의 시뮬레이터",
    setting_device_frame: "기기 프레임",
    setting_device_frame_help: "Xcode가 설치한 기기 프레임으로 시뮬레이터 화면 둘레에 기기 테두리를 그려요.",
    setting_device_frame_keywords: "베젤 테두리 bezel chrome simulator",
    setting_xcode: "Xcode",
    setting_xcode_help: "기기 프레임을 읽어 올 Xcode예요. 자동이면 xcode-select가 고른 Xcode를 써요.",
    setting_xcode_keywords: "xcode-select 개발자 경로 시뮬레이터 프레임",
    xcode_automatic: "자동",
    choose_ellipsis: "선택…",
    reset_to_automatic: "자동으로 되돌리기",
    xcode_checking: "Xcode를 찾는 중…",
    xcode_found: |version, app, frames| format!("{app}의 Xcode {version}, 기기 프레임 {frames}개"),
    xcode_no_frames: |app| {
        format!(
            "{app}이(가) 설치한 기기 프레임이 없어요. Xcode를 한 번 열어 시뮬레이터 구성 요소를 설치해 주세요."
        )
    },
    xcode_not_xcode: |path| format!("{path}은(는) Xcode 앱이 아니에요."),
    xcode_missing: "Xcode를 찾지 못했어요. 기기 프레임을 그리려면 Xcode를 선택해 주세요.",

    thread_completed: "스레드 완료",
    approval_needed: "승인 필요",
    input_needed: "입력 필요",
    thread_failed: "스레드 실패",

    usage_of: |name| format!("{name} 사용량"),
    usage_menu_item: |name| format!("{name} 사용량"),
    usage_needs_access: "이 프로바이더의 한도를 보려면 사용량 접근을 허용하세요.",
    usage_unavailable: "한도를 읽지 못했어요.",
    usage_not_checked: "확인 안 됨",
    refresh_usage: "사용량 한도 새로고침",
    allow_usage_access: "사용량 접근 허용",
    allow_usage_access_title: "사용량 접근을 허용할까요?",
    allow_usage_access_body: |name| {
        format!(
            "서버가 {name}의 로그인 정보와 로컬 사용량 파일을 읽어 한도를 보여 줘요. 이 설정은 서버에 저장돼요."
        )
    },
    allow: "허용",
    reset_credits: |count, expires| match (count, expires) {
        (0, _) => "모아 둔 재설정 크레딧이 없어요".to_owned(),
        (_, Some(expires)) => format!("재설정 크레딧 {count}개, 다음 크레딧은 {expires} 후 만료"),
        (_, None) => format!("재설정 크레딧 {count}개"),
    },
    reset_option: |label, count, expires| match expires {
        Some(expires) => format!("{label}, {count}개 남음, {expires} 후 만료"),
        None => format!("{label}, {count}개 남음"),
    },
    use_reset: "지금 재설정",
    use_reset_title: "재설정 크레딧을 사용할까요?",
    use_reset_body: "계정의 크레딧 하나를 사용해 지금의 한도 창을 비워요. 되돌릴 수 없어요.",
    use_reset_option_body: |label, description| format!("{label}: {description} 되돌릴 수 없어요."),
    reset_done: "한도를 재설정했어요.",
    reset_nothing: "재설정할 사용량이 없었어요.",
    reset_no_credit: "남은 재설정 크레딧이 없어요.",
    reset_already_used: "이미 사용한 크레딧이에요.",
    reset_answered: "서버가 재설정 요청에 답했어요.",
    changes: "변경 사항",
    whole_thread: "스레드 전체",
    turn_number: |turn| format!("{turn}번째 턴"),
    latest_turn: |turn| format!("{turn}번째 턴, 최근"),
    files_changed: |count| format!("파일 {count}개 변경"),
    no_changes_yet: "아직 변경 사항이 없어요. 턴이 끝나면 여기에 보여요.",
    nothing_changed: "바뀐 내용이 없어요.",
    loading_changes: "변경 사항 불러오는 중…",
    could_not_load_changes: |error| format!("변경 사항을 불러오지 못했어요: {error}"),
    diff_cut_short: "서버가 diff를 일부만 보내서 뒤쪽 파일이 빠져 있어요.",
    binary_file: "바이너리 파일이라 보여 주지 않아요.",
    renamed_from: |path| format!("{path}에서 이름 바뀜"),
    show_changes_tooltip: "이 변경 사항 보기",
    choose_workspace: "작업 공간 선택",
    choose_branch: "브랜치 선택",
    use_previous_worktree: "이전 워크트리 사용",
    workspace_heading: "작업 공간",
    current_checkout: "현재 체크아웃",
    local_checkout: "로컬 체크아웃",
    new_worktree: "새 워크트리",
    previous_worktree: "이전 워크트리",
    previous_worktree_on: |branch| format!("이전 워크트리 ({branch})"),
    worktree_named: |name| format!("워크트리 {name}"),
    select_branch: "브랜치 선택",
    branch_from: |branch| format!("{branch}에서 시작"),
    search_branches: "브랜치를 찾거나 새로 만들기",
    create_branch: |name| format!("“{name}” 브랜치 만들기"),
    loading_branches: "브랜치를 불러오는 중…",
    no_matching_branches: "맞는 브랜치가 없어요",
    checked_out_in_worktree: "워크트리에서 사용 중",
    no_base_branch: "새 워크트리가 시작할 브랜치를 고르세요",
    could_not_switch_branch: |reason| format!("브랜치를 바꾸지 못했어요: {reason}"),
    pull_request: "풀 리퀘스트",
    pull_request_open: "열림",
    pull_request_draft: "초안",
    pull_request_closed: "닫힘",
    pull_request_merged: "병합됨",
    no_pull_request: "풀 리퀘스트 없음",
    no_pull_request_body: "이 스레드에 연결된 풀 리퀘스트가 없어요.",
    pull_request_not_read: "아직 호스트에서 읽어 오지 않았어요.",
    checks: "검사",
    checks_passing: "모든 검사를 통과했어요",
    checks_failing: "통과하지 못한 검사가 있어요",
    checks_pending: "아직 끝나지 않은 검사가 있어요",
    check_counts: |passed, failed, pending, skipped| {
        [
            (failed, "실패"),
            (pending, "진행 중"),
            (passed, "통과"),
            (skipped, "건너뜀"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, kind)| format!("{kind} {count}"))
        .collect::<Vec<_>>()
        .join(", ")
    },
    no_checks: "보고된 검사가 없어요.",
    loading_checks: "검사 불러오는 중…",
    could_not_load_checks: |error| format!("검사를 불러오지 못했어요: {error}"),
    refresh_checks: "검사 새로 고침",
    required_check: "필수",
    review_approved: "승인됨",
    review_changes_requested: "변경 요청됨",
    review_required: "리뷰 대기 중",
    open_pull_request_in_browser: "브라우저에서 열기",
    copy_pull_request_number: "풀 리퀘스트 번호 복사",
    show_pull_request_tooltip: |number| format!("풀 리퀘스트 #{number} 보기"),
    checkout_pull_request: "새 스레드에서 풀 리퀘스트 열기…",
    checkout_pull_request_title: "풀 리퀘스트 체크아웃",
    checkout_pull_request_body: "풀 리퀘스트를 찾은 뒤, 프로젝트 폴더나 새 워크트리에서 그 브랜치로 스레드를 시작해요.",
    checkout_pull_request_placeholder: "PR URL, 체크아웃 명령, #42 또는 owner/repo#42",
    checkout_pull_request_invalid: "풀 리퀘스트 URL, 체크아웃 명령, 123, #123 또는 owner/repo#123 형식으로 입력하세요.",
    looking_up_pull_request: "찾는 중…",
    could_not_find_pull_request: |error| format!("풀 리퀘스트를 찾지 못했어요: {error}"),
    check_out_here: "여기에 체크아웃",
    check_out_in_new_worktree: "새 워크트리",
    could_not_check_out_pull_request: |error| {
        format!("풀 리퀘스트를 체크아웃하지 못했어요: {error}")
    },
    not_on_pull_request_head: "로컬 작업 때문에 워크트리가 풀 리퀘스트의 최신 커밋에 있지 않아요.",
    git_commit: "커밋",
    git_commit_push: "커밋 후 푸시",
    git_commit_push_pr: "커밋, 푸시 후 PR",
    git_push: "푸시",
    git_push_pr: "푸시 후 PR 만들기",
    git_create_pr: "PR 만들기",
    git_pull: "풀",
    git_sync: "브랜치 맞추기",
    git_publish: "저장소 게시",
    git_more_actions: "다른 Git 작업",
    git_busy: "Git 작업이 진행 중이에요.",
    git_no_status: "저장소 상태를 읽고 있어요.",
    git_detached: "체크아웃한 브랜치가 없어요. 먼저 브랜치를 체크아웃하세요.",
    git_up_to_date: "브랜치가 최신 상태예요.",
    git_nothing_to_push: "푸시할 로컬 커밋이 없어요.",
    git_diverged: "브랜치가 원격과 갈라졌어요. 먼저 리베이스하거나 병합하세요.",
    git_behind: "원격에 새 커밋이 있어요. 먼저 풀하거나 리베이스하세요.",
    git_no_remote: "푸시하려면 origin 같은 원격을 추가하세요.",
    commit_changes: "변경 사항 커밋",
    commit_changes_body: "메시지를 비워 두면 대신 작성해 드려요.",
    commit_message_placeholder: "커밋 메시지",
    commit_on_new_branch: "새 브랜치에 커밋",
    pushes_to_default_branch: |branch| {
        format!(
            "기본 브랜치인 {branch}에 푸시해요. 새 브랜치에 커밋하면 {branch}는 그대로 둘 수 있어요."
        )
    },
    push_to_default_title: |branch| format!("{branch}에 푸시할까요?"),
    push_to_default_body: |branch| format!("기본 브랜치인 {branch}의 로컬 커밋을 푸시해요."),
    git_starting: "시작하는 중…",
    git_creating_branch: "브랜치 만드는 중…",
    git_committing: "커밋하는 중…",
    git_pushing: "푸시하는 중…",
    git_creating_pr: "PR 만드는 중…",
    git_running_hook: |hook| format!("{hook} 실행 중…"),
    git_step_failed: |phase, error| {
        let step = match phase {
            Some(ActionPhase::Branch) => "브랜치 만들기",
            Some(ActionPhase::Commit) => "커밋",
            Some(ActionPhase::Push) => "푸시",
            Some(ActionPhase::Pr) => "PR 만들기",
            None => "Git 작업",
        };
        format!("{step}: {error}")
    },
    git_report: |summary| {
        let mut parts = Vec::new();
        if let Some(branch) = &summary.branch {
            parts.push(format!("{branch} 브랜치 만듦"));
        }
        if let Some(commit) = &summary.commit {
            parts.push(format!("{commit} 커밋함"));
        }
        if let Some(remote) = &summary.pushed_to {
            parts.push(format!("{remote}에 푸시함"));
        }
        if let Some(pr) = &summary.pull_request {
            let verb = if pr.created { "만듦" } else { "찾음" };
            parts.push(match pr.number {
                Some(number) => format!("PR #{number} {verb}"),
                None => format!("PR {verb}"),
            });
        }
        if parts.is_empty() {
            "할 일이 없었어요".to_owned()
        } else {
            parts.join(", ")
        }
    },

    menu_command_palette: "명령 팔레트…",
    menu_go_to_file: "파일로 이동…",
    toggle_changes: "변경 사항 보기 전환",
    toggle_pull_request: "풀 리퀘스트 보기 전환",
    #[cfg(all(target_os = "macos", debug_assertions))]
    mac_app: MacAppStrings {
        tab: "Mac 앱",
        toggle: "Mac 앱 미러 보기 전환",
        hint: "미러링할 창을 고르세요. 클릭과 키는 포인터를 옮기거나 포커스를 가져가지 않고 그 앱에만 전달돼요.",
        no_windows: "화면에 다른 앱의 창이 없어요.",
        windows: "창 목록",
        refresh: "새로고침",
    },
    palette_placeholder: "명령, 프로젝트, 스레드 검색…",
    palette_actions: "명령",
    palette_recent_threads: "최근 스레드",
    palette_threads: "스레드",
    palette_projects: "프로젝트",
    palette_no_results: "맞는 결과가 없어요.",
    current_thread: "지금 스레드",
    file_picker_placeholder: "파일 검색…",
    searching_files: "파일을 찾는 중…",
    no_matching_files: "맞는 파일이 없어요.",
    no_files: "파일이 없어요.",
    open_a_thread_for_files: "스레드를 열면 그 프로젝트의 파일을 찾을 수 있어요.",
    open_file: "열기",
};

/// Minutes as "3m", or "1h 5m" from an hour on.
fn duration_en(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// Minutes as "3분", or "1시간 5분" from an hour on.
fn duration_ko(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}분"),
        (hours, 0) => format!("{hours}시간"),
        (hours, minutes) => format!("{hours}시간 {minutes}분"),
    }
}
