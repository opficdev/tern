//! The servers' text, in English and Korean: the connect form, what it says
//! about the server on this Mac, and the folder browser. `docs/l10n.md`
//! governs how it reads.

use gpui_kit::App;
use tern_connections::pairing::PairingError;
use tern_l10n::Locale;

/// The servers' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The servers' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    pub connect_heading: &'static str,
    pub add_server_heading: &'static str,
    pub connect_help: &'static str,
    pub server_placeholder: &'static str,
    pub code_placeholder: &'static str,
    pub connect: &'static str,
    pub connecting: &'static str,
    pub cancel: &'static str,
    pub connected_but_unsaved: fn(&str) -> String,
    pub session_rejected: &'static str,
    pub server_session_rejected: fn(&str) -> String,
    pub session_unreadable: fn(&str) -> String,
    pub pairing_error: fn(&PairingError) -> String,
    pub local_looking: &'static str,
    pub local_pairing: &'static str,
    pub local_starting: &'static str,
    pub local_running: &'static str,
    pub local_stopped: &'static str,
    pub local_elsewhere: fn(&str) -> String,
    pub local_start: &'static str,
    pub local_no_cli: &'static str,
    pub choose_path_ellipsis: &'static str,
    pub t3_choose_prompt: &'static str,
    pub local_pair_failed: fn(&str) -> String,
    pub local_start_failed: fn(&str) -> String,
    pub local_start_timeout: &'static str,
    /// `tern-server` would not start, with why.
    pub front_not_started: fn(&str) -> String,
    /// `tern-server` stopped on its own.
    pub front_stopped: &'static str,
    /// tern's own server would not start, with why, so tern runs T3 Code's.
    pub own_not_started: fn(&str) -> String,
    /// tern's own server stopped on its own.
    pub own_stopped: &'static str,
    /// No Node to run tern's own server.
    pub own_no_node: &'static str,
    pub retry: &'static str,
    pub local_ask_title: &'static str,
    pub local_ask_body: &'static str,
    pub not_now: &'static str,
    pub start_server: &'static str,
    pub add_project: &'static str,
    pub add_project_prompt: &'static str,
    /// The folder browser's button to the folder above.
    pub folder_up: &'static str,
    /// Shown in place of folders for a path the server cannot list.
    pub folder_path_hint: &'static str,
    pub no_folders: &'static str,
}

static EN: Text = Text {
    connect_heading: "Connect to a server",
    add_server_heading: "Add a server",
    connect_help: "Run `t3 pair` on the machine the server runs on, then paste the pairing link it prints. A server address and a code work too.",
    server_placeholder: "Server, such as 127.0.0.1:3773",
    code_placeholder: "Pairing link or code",
    connect: "Connect",
    connecting: "Connecting…",
    cancel: "Cancel",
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
    local_looking: "Looking for a server on this Mac…",
    local_pairing: "Connecting to the server on this Mac…",
    local_starting: "Starting a server on this Mac…",
    local_running: "A server is running on this Mac.",
    local_stopped: "No server is running on this Mac.",
    local_elsewhere: |address| {
        format!(
            "tern can't pair with the server at {address} by itself. Paste a code from `t3 pair` below, or start a server of your own."
        )
    },
    local_start: "Start a local server",
    local_no_cli: "tern can't find the t3 CLI, so it can't connect to or start a server on this Mac by itself.",
    choose_path_ellipsis: "Choose path…",
    t3_choose_prompt: "Choose the t3 command line tool",
    local_pair_failed: |reason| format!("Couldn't connect to the server on this Mac: {reason}"),
    local_start_failed: |reason| format!("Couldn't run the local server: {reason}"),
    local_start_timeout: "The local server didn't answer in time. Its output is in ~/Library/Application Support/tern/local-server.log.",
    front_not_started: |reason| {
        format!(
            "tern-server didn't start, so tern connects to the server on this Mac directly: {reason}"
        )
    },
    front_stopped: "tern-server stopped, so tern connects to the server on this Mac directly.",
    own_not_started: |reason| {
        format!(
            "tern's own server didn't start, so tern uses the existing server on this Mac: {reason}"
        )
    },
    own_stopped: "tern's own server stopped, so tern connects to the server on this Mac directly.",
    own_no_node: "Node isn't installed or is too old. Install Node 24 or later, or choose it under ‘Local server’ in Settings",
    retry: "Retry",
    local_ask_title: "Start a server on this Mac?",
    local_ask_body: "No server is running on this Mac. tern can run `t3 serve` in the background, connect to it, and stop it when you quit. You can change this anytime under ‘Local server’ in Settings.",
    not_now: "Not now",
    start_server: "Start",
    add_project: "Add project",
    add_project_prompt: "Add",
    folder_up: "Enclosing folder",
    folder_path_hint: "Type a path that starts with / or ~/.",
    no_folders: "No folders here.",
};

static KO: Text = Text {
    connect_heading: "서버에 연결",
    add_server_heading: "서버 추가",
    connect_help: "서버가 실행 중인 컴퓨터에서 `t3 pair`를 실행한 뒤 출력된 페어링 링크를 붙여 넣으세요. 서버 주소와 코드로도 연결할 수 있어요.",
    server_placeholder: "서버 (예: 127.0.0.1:3773)",
    code_placeholder: "페어링 링크 또는 코드",
    connect: "연결",
    connecting: "연결 중…",
    cancel: "취소",
    connected_but_unsaved: |error| format!("연결했지만 저장하지 못했어요: {error}"),
    session_rejected: "서버가 이 세션을 거부했어요. 다시 페어링하세요.",
    server_session_rejected: |name| {
        format!(
            "“{name}” 서버가 세션을 거부해서 목록에서 제거했어요. 다시 쓰려면 다시 페어링하세요."
        )
    },
    session_unreadable: |error| {
        format!("키체인에서 저장된 세션을 읽지 못했어요: {error}. 다시 페어링해서 연결하세요.")
    },
    pairing_error: |error| match error {
        PairingError::NoServer => "서버 주소를 입력하세요".to_owned(),
        PairingError::NoCode => "페어링 코드나 링크를 입력하세요".to_owned(),
        PairingError::BadServer(server) => format!("“{server}”은(는) 올바른 서버 주소가 아니에요"),
        PairingError::Expired => "페어링 코드가 틀렸거나 이미 쓰였거나 만료됐어요".to_owned(),
        PairingError::Refused(reason) => format!("서버가 페어링 코드를 거부했어요: {reason}"),
        PairingError::Unreachable(reason) => format!("서버에 연결할 수 없어요: {reason}"),
    },
    local_looking: "이 Mac에서 서버를 찾는 중…",
    local_pairing: "이 Mac의 서버에 연결하는 중…",
    local_starting: "이 Mac에서 서버를 시작하는 중…",
    local_running: "이 Mac에서 서버가 실행 중이에요.",
    local_stopped: "이 Mac에서 실행 중인 서버가 없어요.",
    local_elsewhere: |address| {
        format!(
            "{address}에서 실행 중인 서버는 자동으로 연결할 수 없어요. 아래에 `t3 pair`로 받은 코드를 붙여 넣거나 새 서버를 시작하세요."
        )
    },
    local_start: "로컬 서버 시작",
    local_no_cli: "t3 명령을 찾지 못해서 이 Mac의 서버에 자동으로 연결하거나 서버를 시작할 수 없어요.",
    choose_path_ellipsis: "경로 선택…",
    t3_choose_prompt: "t3 명령줄 도구를 선택하세요",
    local_pair_failed: |reason| format!("이 Mac의 서버에 연결하지 못했어요: {reason}"),
    local_start_failed: |reason| format!("로컬 서버를 실행하지 못했어요: {reason}"),
    local_start_timeout: "로컬 서버가 시간 안에 응답하지 않았어요. 로그는 ~/Library/Application Support/tern/local-server.log에 있어요.",
    front_not_started: |reason| {
        format!("tern-server를 시작하지 못해서 이 Mac의 서버에 바로 연결해요: {reason}")
    },
    front_stopped: "tern-server가 멈춰서 이 Mac의 서버에 바로 연결해요.",
    own_not_started: |reason| {
        format!("tern 자체 서버를 시작하지 못해서 이 Mac의 기존 서버를 써요: {reason}")
    },
    own_stopped: "tern 자체 서버가 멈춰서 이 Mac의 서버에 바로 연결해요.",
    own_no_node: "Node가 없거나 너무 오래된 버전이에요. Node 24 이상을 설치하거나 설정의 ‘로컬 서버’에서 위치를 선택하세요",
    retry: "다시 시도",
    local_ask_title: "이 Mac에서 서버를 시작할까요?",
    local_ask_body: "이 Mac에서 실행 중인 서버가 없어요. tern이 백그라운드에서 `t3 serve`를 실행해 연결하고 tern을 종료하면 서버도 함께 종료돼요. 설정의 ‘로컬 서버’에서 언제든 바꿀 수 있어요.",
    not_now: "나중에",
    start_server: "시작",
    add_project: "프로젝트 추가",
    add_project_prompt: "추가",
    folder_up: "상위 폴더",
    folder_path_hint: "/ 또는 ~/로 시작하는 경로를 입력하세요.",
    no_folders: "폴더가 없어요.",
};
