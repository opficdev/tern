//! Runs the server connection off the UI thread.
//!
//! `tern-core` needs a Tokio runtime and GPUI has its own executor, so the
//! connection lives on a thread of its own. It reports to the UI over one
//! channel and takes requests from it over another.

use std::convert::Infallible;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use tern_core::activity::{self, Presence};
use tern_core::composer_attachments::{self, Outgoing};
use tern_core::project_search;
use tern_core::{ConnectError, Connection, Endpoint, RpcError, Subscription};
use tern_devices::device::ScreenConfig;
use tern_protocol::activity::REPORT_CLIENT_ACTIVITY;
use tern_protocol::attachments::{
    AssetUrl, Attachment, CREATE_ASSET_URL, CREATE_UPLOAD_URL, CreateAssetUrlInput,
    CreateUploadUrlInput, FileUpload, ImageUpload, PERSIST_CHAT_ATTACHMENTS,
    PersistChatAttachments, PersistedAttachments, UploadUrl, file_attachment,
};
use tern_protocol::command::{
    Command, ContextRecord, DISPATCH_COMMAND, DispatchResult, LAUNCH_THREAD, LaunchResult,
    LaunchThread, MessageContext,
};
use tern_protocol::device::{
    DEVICE_CLOSE, DEVICE_CONFIGURE, DEVICE_LIST, DEVICE_OPEN, DEVICE_SHUTDOWN, DeviceCloseInput,
    DeviceConfigureInput, DeviceError, DeviceListInput, DeviceOpenInput, DevicePlatform,
    DeviceServiceState, DeviceShutdownInput, SUBSCRIBE_DEVICE_STATE,
};
use tern_protocol::diff::{GET_TURN_DIFF, GetTurnDiffInput, TurnDiff};
use tern_protocol::filesystem::{BrowseInput, BrowseResult, FILESYSTEM_BROWSE};
use tern_protocol::git::{ActionProgressEvent, GIT_RUN_STACKED_ACTION, RunStackedActionInput};
use tern_protocol::ids::{MessageId, ThreadId, TurnItemId};
use tern_protocol::mcp::{
    MCP_SIGN_IN_COMPLETE, MCP_SIGN_IN_START, McpSignInCompleteInput, McpSignInCompleteResult,
    McpSignInStartInput, McpSignInStartResult,
};
use tern_protocol::project::{
    EntryKind, READ_FILE, ReadFileInput, ReadFileResult, SEARCH_ENTRIES, SearchEntriesInput,
    SearchEntriesResult,
};
use tern_protocol::project::{PROJECTS_MUTATE, ProjectMutation};
use tern_protocol::project::{SEARCH_CONTENTS, SearchContentsInput, SearchContentsResult};
use tern_protocol::provider_setup::{
    AUTH_CANCEL, AUTH_LOGOUT, AUTH_REMOVE_METHOD, AUTH_RESPOND, AUTH_START, AUTH_SUBSCRIBE,
    AuthRemoveMethodInput, AuthRespondInput, AuthStartInput, AuthState, FlowInput, INSTALL_CANCEL,
    INSTALL_REMOVE, INSTALL_START, INSTALL_SUBSCRIBE, InstallCancelInput, InstallState, SetupInput,
};
use tern_protocol::pull_request::{
    GIT_PREPARE_PULL_REQUEST_THREAD, GIT_RESOLVE_PULL_REQUEST, PULL_REQUESTS_CHECKS,
    PreparePullRequestThreadInput, PreparePullRequestThreadResult, PullRequestChecks,
    PullRequestRef, PullRequestRefInput, ResolvePullRequestResult, ResolvedPullRequest,
};
use tern_protocol::scheduled_task::{
    DELETE_SCHEDULED_TASK, RUN_SCHEDULED_TASK_NOW, SET_SCHEDULED_TASK_ENABLED,
    SUBSCRIBE_SCHEDULED_TASKS, ScheduledTaskList, ScheduledTaskRef, ScheduledTaskResult,
    SetScheduledTaskEnabled, UPSERT_SCHEDULED_TASK, UpsertScheduledTask,
};
use tern_protocol::search::{
    SEARCH_THREADS, SearchThreadsInput, SearchThreadsResult, ThreadSearchMatch,
};
use tern_protocol::server::{
    ConfigStreamEvent, SUBSCRIBE_SERVER_CONFIG, ServerConfig, ServerProvider, ServerSettings,
    SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput,
};
use tern_protocol::shell::{
    ArchivedShellSnapshot, GET_ARCHIVED_SHELL, SUBSCRIBE_SHELL, ShellStreamItem,
    SubscribeShellInput,
};
use tern_protocol::terminal::{
    AttachEvent, AttachInput, MetadataEvent, ResizeInput, SUBSCRIBE_TERMINAL_METADATA, WriteInput,
};
use tern_protocol::thread::{
    CommandOutputFrame, GET_TURN_ITEM, GetTurnItemInput, GetTurnItemResult,
    ORCHESTRATION_PROTOCOL_HEADER, PromptSuggestion, SUBSCRIBE_COMMAND_OUTPUT,
    SUBSCRIBE_PROMPT_SUGGESTION, SUBSCRIBE_THREAD, SubscribeCommandOutputInput,
    SubscribePromptSuggestionInput, SubscribeThreadInput, THREAD_HISTORY_PATH, ThreadHistoryPage,
    ThreadStreamItem, TurnItem,
};
use tern_protocol::usage_limits::{
    CONSUME_RESET_CREDIT, ConsumeResetCreditInput, ConsumeResetCreditResult, REFRESH_PROVIDERS,
    RefreshProvidersInput,
};
use tern_protocol::vcs::{
    CreateRefInput, CreateRefResult, LIST_REFS_MAX_LIMIT, ListRefsInput, ListRefsResult,
    StatusInput, SwitchRefInput, SwitchRefResult, VCS_CREATE_REF, VCS_LIST_REFS,
    VCS_REFRESH_STATUS, VCS_SWITCH_REF, VcsStatus,
};
use tokio::sync::{mpsc, oneshot, watch};

#[cfg(target_os = "macos")]
pub mod device_stream;
#[cfg(target_os = "macos")]
pub mod device_video;
mod terminals;

const RETRY_DELAY: Duration = Duration::from_secs(2);
/// How long a page of older history may take, as upstream allows.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(6);
/// The most a page of older history may hold. The server stops a page at
/// 1 MiB of rows, which decode larger without the compact encodings.
const HISTORY_LIMIT: u64 = 32 * 1024 * 1024;
/// The most bytes of a stored attachment fetched to show it: a little over
/// the largest image a message takes.
const ATTACHMENT_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    /// The connection is down, with the reason. The backend keeps retrying.
    Disconnected(String),
    /// The server refused the session token. Retrying would not help, so the
    /// backend stops.
    Unauthorized,
}

#[derive(Debug)]
pub enum Event {
    Status(ConnectionStatus),
    Shell(ShellStreamItem),
    /// An item of the open thread's stream. Items of a thread the UI has since
    /// left can still be on their way, so each names its thread.
    Thread(ThreadId, ThreadStreamItem),
    /// The open thread's stream ended, with the reason, while the connection
    /// itself is still up.
    ThreadClosed(ThreadId, String),
    /// The server refused a command, with the reason.
    CommandFailed(String),
    /// The server started this thread.
    Launched(ThreadId),
    /// What the server can run, sent first on each connection.
    Config(ServerConfig),
    /// The server's providers, as it checked them again, with their usage
    /// limits.
    Providers(Vec<ServerProvider>),
    /// A refresh of the usage limits ended, or why it failed. The limits
    /// themselves arrive as [`Event::Providers`].
    LimitsRefreshed(Result<(), String>),
    /// A check of the providers ended, or why it failed. What it found
    /// arrives as [`Event::Providers`].
    ProvidersRefreshed(Result<(), String>),
    /// What redeeming a reset credit did, or why it failed.
    ResetCreditUsed(Result<ConsumeResetCreditResult, String>),
    /// The server's settings after tern changed them.
    Settings(ServerSettings),
    /// Where a provider instance's sign-in through the server is, each
    /// time it changes.
    ProviderAuth(String, AuthState),
    /// Where the server's install of a provider instance's runtime is, each
    /// time it changes.
    ProviderInstall(String, InstallState),
    /// The provider's guess at the next prompt for a thread, or `None` when
    /// it has none.
    PromptSuggestion(ThreadId, Option<PromptSuggestion>),
    /// A turn item fetched whole, with the bodies the stream leaves out.
    TurnItem(ThreadId, Box<TurnItem>),
    /// The archived threads.
    Archived(ArchivedShellSnapshot),
    /// A file the server read, with the line the link named, or why it could
    /// not.
    FileRead {
        path: String,
        line: Option<u32>,
        result: Result<ReadFileResult, String>,
    },
    /// The server's devices and which thread has which open.
    DeviceState(DeviceServiceState),
    /// How the followed device's screen is set up now.
    // Only the macOS device stream sends it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    DeviceScreen(String, ScreenConfig),
    /// Why the followed device's video is not coming.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    DeviceStatus(String, String),
    /// A picture of the followed device, upright.
    #[cfg(target_os = "macos")]
    DeviceFrame(String, crate::device_video::Frame),
    /// What the server found for a message search, with the query it ran.
    /// A search that failed finds nothing.
    SearchResults(String, Vec<ThreadSearchMatch>),
    /// Output of a running command.
    CommandOutput(ThreadId, TurnItemId, CommandOutputFrame),
    /// The server's folders at a path it was asked to list, or why it could not.
    Folders(String, Result<BrowseResult, String>),
    /// The files of a folder that match a query, or why the search failed.
    Entries {
        cwd: String,
        query: String,
        result: Result<SearchEntriesResult, String>,
    },
    /// The lines of the files that match a text search, by the ticket it
    /// was sent with, or why the search failed.
    ContentsFound {
        ticket: project_search::Ticket,
        result: Result<SearchContentsResult, project_search::Failure>,
    },
    /// What a thread's runs changed between two turn counts, or why it did
    /// not load.
    TurnDiff {
        thread: ThreadId,
        range: (u64, u64),
        result: Result<TurnDiff, String>,
    },
    /// The branches of a folder, or why they could not be listed.
    Refs(String, Result<ListRefsResult, String>),
    /// A folder's repository state, or why it could not be read.
    GitStatus(String, Result<VcsStatus, String>),
    /// A step of a running Git action.
    GitProgress(ActionProgressEvent),
    /// A Git action's stream ended, with why it failed when the server
    /// refused it rather than reporting the failure as progress.
    GitActionEnded {
        action_id: String,
        error: Option<String>,
    },
    /// The branch checked out after a switch or a new branch, or why it
    /// failed. A switch the server does not name a branch for gives `None`.
    CheckedOut(Result<Option<String>, String>),
    /// The page of a thread's conversation before a cursor, or why it did not
    /// load.
    OlderPage {
        thread: ThreadId,
        cursor: String,
        result: Result<ThreadHistoryPage, String>,
    },
    /// The bytes of a stored attachment, such as an image a message carries,
    /// by its id, or why they did not load.
    AttachmentBytes(String, Result<Vec<u8>, String>),
    /// A pull request's checks, `None` when the host reports none, or why
    /// they did not load.
    PullRequestChecks(PullRequestRef, Result<Option<PullRequestChecks>, String>),
    /// A change to the server's list of terminals.
    TerminalMetadata(MetadataEvent),
    /// The server's scheduled tasks, whole, each time they change.
    ScheduledTasks(ScheduledTaskList),
    /// The server refused or ended the scheduled task stream, as one
    /// without scheduled tasks does.
    ScheduledTasksUnavailable,
    /// An item of a followed terminal's stream, its output gathered into a
    /// batch a frame.
    Terminal {
        thread: ThreadId,
        terminal: String,
        event: AttachEvent,
        /// Dropped once the UI has taken a batch of output, which lets the
        /// backend read the stream on.
        read: Option<oneshot::Sender<()>>,
    },
}

#[derive(Debug)]
enum Request {
    /// Follow this thread instead of the one followed so far, if any.
    Open(Option<ThreadId>),
    /// A command, a message's attachments to store first, and the commands
    /// to send before it, each once the one before it went through.
    Dispatch(Command, Vec<Outgoing>, Vec<Command>),
    Launch(Box<LaunchThread>, Vec<Outgoing>),
    LoadAttachment(String),
    MutateProject(ProjectMutation),
    GetTurnItem(ThreadId, TurnItemId),
    GetArchived,
    SearchThreads(String),
    WatchDevice(Option<Watch>),
    DeviceInput(Vec<u8>),
    Device(DeviceCall, oneshot::Sender<Result<(), DeviceCallError>>),
    UpdateSettings(UpdateSettingsInput),
    RefreshLimits,
    RefreshProviders(Option<String>),
    RecheckSignIn(String),
    ConsumeResetCredit(ConsumeResetCreditInput),
    ReadFile {
        cwd: String,
        path: String,
        line: Option<u32>,
    },
    FollowOutput(ThreadId, TurnItemId),
    Browse(String),
    SearchEntries {
        cwd: String,
        query: String,
    },
    SearchContents(project_search::Ticket, SearchContentsInput),
    CancelContentSearch,
    ListRefs(String),
    SwitchRef {
        cwd: String,
        ref_name: String,
    },
    CreateRef {
        cwd: String,
        ref_name: String,
    },
    LoadOlder(ThreadId, String),
    TurnDiff(ThreadId, (u64, u64)),
    PullRequestChecks(PullRequestRef),
    ResolvePullRequestRef(
        PullRequestRefInput,
        oneshot::Sender<Result<ResolvedPullRequest, String>>,
    ),
    PreparePullRequestThread(
        PreparePullRequestThreadInput,
        oneshot::Sender<Result<PreparePullRequestThreadResult, String>>,
    ),
    GitStatus(String),
    RunGitAction(RunStackedActionInput),
    AttachTerminal(AttachInput),
    WriteTerminal(WriteInput),
    ResizeTerminal(ResizeInput),
    CloseTerminal(ThreadId, String),
    McpSignInStart(
        McpSignInStartInput,
        oneshot::Sender<Result<McpSignInStartResult, String>>,
    ),
    McpSignInComplete(
        McpSignInCompleteInput,
        oneshot::Sender<Result<McpSignInCompleteResult, String>>,
    ),
    ScheduledTask(ScheduledTaskCall, oneshot::Sender<Result<(), String>>),
    /// Follow these provider instances' sign-in and install instead of the
    /// ones followed so far.
    WatchProviderSetup(Vec<String>),
    ProviderSetup(SetupCall, oneshot::Sender<Result<(), String>>),
    FindRefs(String, oneshot::Sender<Result<ListRefsResult, String>>),
}

/// A device the backend follows through the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub device: String,
    pub platform: DevicePlatform,
}

/// A device call. The state after it arrives as [`Event::DeviceState`].
#[derive(Debug)]
pub enum DeviceCall {
    Configure(DeviceConfigureInput),
    List(DeviceListInput),
    Open(DeviceOpenInput),
    Close(DeviceCloseInput),
    Shutdown(DeviceShutdownInput),
}

/// Why a device call failed: one of the server's device errors, or another
/// failure in its words.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceCallError {
    Device(DeviceError),
    Other(String),
}

impl From<RpcError> for DeviceCallError {
    fn from(error: RpcError) -> Self {
        match &error {
            RpcError::Failed(value) => serde_json::from_value(value.clone())
                .map(DeviceCallError::Device)
                .unwrap_or_else(|_| DeviceCallError::Other(error.to_string())),
            _ => DeviceCallError::Other(error.to_string()),
        }
    }
}

/// A change to a scheduled task. The list after it arrives as
/// [`Event::ScheduledTasks`].
#[derive(Debug)]
pub enum ScheduledTaskCall {
    Upsert(Box<UpsertScheduledTask>),
    SetEnabled(SetScheduledTaskEnabled),
    Delete(ScheduledTaskRef),
    RunNow(ScheduledTaskRef),
}

/// A step of setting a provider up through the server. The state after it
/// arrives as [`Event::ProviderAuth`] or [`Event::ProviderInstall`].
#[derive(Debug)]
pub enum SetupCall {
    SignIn(AuthStartInput),
    Respond(AuthRespondInput),
    CancelSignIn(FlowInput),
    RemoveAccount(AuthRemoveMethodInput),
    SignOut(SetupInput),
    Install(SetupInput),
    CancelInstall(InstallCancelInput),
    RemoveInstall(SetupInput),
}

impl SetupCall {
    /// The provider instance the step is for.
    pub fn instance(&self) -> &str {
        match self {
            SetupCall::SignIn(input) => &input.instance_id,
            SetupCall::Respond(input) => &input.instance_id,
            SetupCall::CancelSignIn(input) => &input.instance_id,
            SetupCall::RemoveAccount(input) => &input.instance_id,
            SetupCall::SignOut(input)
            | SetupCall::Install(input)
            | SetupCall::RemoveInstall(input) => &input.instance_id,
            SetupCall::CancelInstall(input) => &input.instance_id,
        }
    }
}

/// The UI's handle to the backend thread. Dropping the event receiver stops
/// the thread.
#[derive(Debug, Clone)]
pub struct Backend {
    requests: mpsc::UnboundedSender<Request>,
}

impl Backend {
    /// Follows the server's shell until the UI goes away, reconnecting whenever
    /// the connection drops. The server is kept told how `presence` is, so it
    /// goes on checking the providers while the window is in use.
    pub fn start(
        endpoint: Endpoint,
        mut presence: watch::Receiver<Presence>,
    ) -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (events, receiver) = mpsc::unbounded_channel();
        let (requests, mut pending) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("tern-backend".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to start the backend runtime");
                runtime.block_on(async {
                    tokio::select! {
                        () = events.closed() => {}
                        () = run(&endpoint, &events, &mut pending, &mut presence) => {}
                    }
                });
            })
            .expect("failed to start the backend thread");
        (Self { requests }, receiver)
    }

    /// Follows `thread` as well as the shell, or no thread for `None`. Its
    /// stream starts with a snapshot.
    pub fn open_thread(&self, thread: Option<ThreadId>) {
        // A send fails only once the backend thread is gone, and it outlives the UI.
        let _ = self.requests.send(Request::Open(thread));
    }

    /// Sends `command` to the server. A failure arrives as
    /// [`Event::CommandFailed`]. While the connection is down the command waits
    /// for the next one.
    pub fn dispatch(&self, command: Command) {
        self.dispatch_with(command, Vec::new());
    }

    /// Sends `command`, a message, with `attachments` stored first and
    /// attached, and the records of their chips.
    pub fn dispatch_with(&self, command: Command, attachments: Vec<Outgoing>) {
        self.dispatch_after(Vec::new(), command, attachments);
    }

    /// Sends `command` as [`Self::dispatch_with`] does, once `before` went
    /// through one by one, after its attachments are stored. When one of
    /// them fails, `command` is not sent.
    pub fn dispatch_after(
        &self,
        before: Vec<Command>,
        command: Command,
        attachments: Vec<Outgoing>,
    ) {
        let _ = self
            .requests
            .send(Request::Dispatch(command, attachments, before));
    }

    /// Fetches a stored attachment's bytes, to show an image a message
    /// carries. They arrive as [`Event::AttachmentBytes`].
    pub fn load_attachment(&self, id: String) {
        let _ = self.requests.send(Request::LoadAttachment(id));
    }

    /// Streams a running command's output, as [`Event::CommandOutput`], until
    /// the command ends.
    pub fn follow_output(&self, thread: ThreadId, item: TurnItemId) {
        let _ = self.requests.send(Request::FollowOutput(thread, item));
    }

    /// Follows a terminal, opening it if it is new. Its stream arrives as
    /// [`Event::Terminal`], starting with a snapshot, and is followed again
    /// after a reconnect.
    pub fn attach_terminal(&self, input: AttachInput) {
        let _ = self.requests.send(Request::AttachTerminal(input));
    }

    /// Types into a terminal.
    pub fn write_terminal(&self, input: WriteInput) {
        let _ = self.requests.send(Request::WriteTerminal(input));
    }

    pub fn resize_terminal(&self, input: ResizeInput) {
        let _ = self.requests.send(Request::ResizeTerminal(input));
    }

    /// Ends a terminal's shell and stops following it.
    pub fn close_terminal(&self, thread: ThreadId, terminal: String) {
        let _ = self.requests.send(Request::CloseTerminal(thread, terminal));
    }

    /// Fetches the archived threads. They arrive as [`Event::Archived`].
    pub fn get_archived(&self) {
        let _ = self.requests.send(Request::GetArchived);
    }

    /// Changes the server's settings. The result arrives as
    /// [`Event::Settings`], and a failure as [`Event::CommandFailed`].
    pub fn update_settings(&self, patch: SettingsPatch) {
        let input = UpdateSettingsInput::patch(patch);
        let _ = self.requests.send(Request::UpdateSettings(input));
    }

    /// Lets the server read a provider's sign-in to show its usage limits.
    /// The settings arrive as [`Event::Settings`], and a failure as
    /// [`Event::CommandFailed`].
    pub fn allow_usage_access(
        &self,
        instance: &str,
        driver: &str,
        saved: Option<&serde_json::Value>,
    ) {
        let input = UpdateSettingsInput::allow_usage_access(instance, driver, saved);
        let _ = self.requests.send(Request::UpdateSettings(input));
    }

    /// Saves one provider instance's settings, whole. The settings arrive
    /// as [`Event::Settings`], and a failure as [`Event::CommandFailed`].
    pub fn save_provider_instance(&self, instance: &str, settings: serde_json::Value) {
        let input = UpdateSettingsInput::upsert_instance(instance, settings);
        let _ = self.requests.send(Request::UpdateSettings(input));
    }

    /// Forgets one provider instance's settings. The settings arrive as
    /// [`Event::Settings`], and a failure as [`Event::CommandFailed`].
    pub fn remove_provider_instance(&self, instance: &str) {
        let input = UpdateSettingsInput::remove_instance(instance);
        let _ = self.requests.send(Request::UpdateSettings(input));
    }

    /// Follows these provider instances' sign-in and install, as
    /// [`Event::ProviderAuth`] and [`Event::ProviderInstall`], across
    /// reconnects.
    pub fn watch_provider_setup(&self, instances: Vec<String>) {
        let _ = self.requests.send(Request::WatchProviderSetup(instances));
    }

    /// Takes a step of setting a provider up. The answer says whether the
    /// server took it, or why not in its words.
    pub fn provider_setup(&self, call: SetupCall) -> oneshot::Receiver<Result<(), String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::ProviderSetup(call, reply));
        answer
    }

    /// Asks the server to read every provider's usage limits again. The end
    /// arrives as [`Event::LimitsRefreshed`].
    pub fn refresh_limits(&self) {
        let _ = self.requests.send(Request::RefreshLimits);
    }

    /// Asks the server to check one provider again, or all of them, such as
    /// whether it is signed in. The end arrives as
    /// [`Event::ProvidersRefreshed`].
    pub fn refresh_providers(&self, instance: Option<String>) {
        let _ = self.requests.send(Request::RefreshProviders(instance));
    }

    /// Asks the server to check `instance` again past what it cached, as its
    /// sign-in changed outside the server. The end arrives as
    /// [`Event::ProvidersRefreshed`].
    pub fn recheck_sign_in(&self, instance: String) {
        let _ = self.requests.send(Request::RecheckSignIn(instance));
    }

    /// Redeems a banked reset of a provider's limits. What it did arrives as
    /// [`Event::ResetCreditUsed`].
    pub fn consume_reset_credit(&self, instance_id: String, credit_id: Option<String>) {
        let input = ConsumeResetCreditInput {
            instance_id,
            credit_id,
        };
        let _ = self.requests.send(Request::ConsumeResetCredit(input));
    }

    /// Reads a file from the server. It arrives as [`Event::FileRead`].
    pub fn read_file(&self, cwd: String, path: String, line: Option<u32>) {
        let _ = self.requests.send(Request::ReadFile { cwd, path, line });
    }

    /// Follows `device` through the hub, in place of any other, or stops
    /// following. Its pictures arrive as [`Event::DeviceFrame`] and its
    /// screen changes as [`Event::DeviceScreen`].
    pub fn watch_device(&self, device: Option<Watch>) {
        let _ = self.requests.send(Request::WatchDevice(device));
    }

    /// Asks the server to set up, list, open, close or turn off devices.
    /// The answer says whether it did.
    pub fn device(&self, call: DeviceCall) -> oneshot::Receiver<Result<(), DeviceCallError>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::Device(call, reply));
        answer
    }

    /// Sends input, such as a touch, to the followed device.
    pub fn device_input(&self, message: Vec<u8>) {
        let _ = self.requests.send(Request::DeviceInput(message));
    }

    /// Searches the threads' messages for `query`. The matches arrive as
    /// [`Event::SearchResults`].
    pub fn search_threads(&self, query: String) {
        let _ = self.requests.send(Request::SearchThreads(query));
    }

    /// Fetches a turn item whole. It arrives as [`Event::TurnItem`].
    pub fn get_turn_item(&self, thread: ThreadId, item: TurnItemId) {
        let _ = self.requests.send(Request::GetTurnItem(thread, item));
    }

    /// Lists the server's folders at `path`. They arrive as [`Event::Folders`].
    pub fn browse(&self, path: String) {
        let _ = self.requests.send(Request::Browse(path));
    }

    /// Searches the files under `cwd` for `query`. They arrive as
    /// [`Event::Entries`].
    pub fn search_entries(&self, cwd: String, query: String) {
        let _ = self.requests.send(Request::SearchEntries { cwd, query });
    }

    /// Searches the text of the files under a folder, in place of any text
    /// search still out, which the server stops. The lines arrive as
    /// [`Event::ContentsFound`].
    pub fn search_contents(&self, ticket: project_search::Ticket, input: SearchContentsInput) {
        let _ = self.requests.send(Request::SearchContents(ticket, input));
    }

    /// Stops the text search still out, if any.
    pub fn cancel_content_search(&self) {
        let _ = self.requests.send(Request::CancelContentSearch);
    }

    /// Lists the branches of the repository `cwd` is in. They arrive as
    /// [`Event::Refs`].
    pub fn list_refs(&self, cwd: String) {
        let _ = self.requests.send(Request::ListRefs(cwd));
    }

    /// Checks `ref_name` out in `cwd`. The outcome arrives as
    /// [`Event::CheckedOut`].
    pub fn switch_ref(&self, cwd: String, ref_name: String) {
        let _ = self.requests.send(Request::SwitchRef { cwd, ref_name });
    }

    /// Creates the branch `ref_name` in `cwd` and checks it out. The outcome
    /// arrives as [`Event::CheckedOut`].
    pub fn create_ref(&self, cwd: String, ref_name: String) {
        let _ = self.requests.send(Request::CreateRef { cwd, ref_name });
    }

    /// Reads the repository state of `cwd` again. It arrives as
    /// [`Event::GitStatus`].
    pub fn git_status(&self, cwd: String) {
        let _ = self.requests.send(Request::GitStatus(cwd));
    }

    /// Runs a Git action. Its steps arrive as [`Event::GitProgress`], and
    /// [`Event::GitActionEnded`] follows the last.
    pub fn run_git_action(&self, input: RunStackedActionInput) {
        let _ = self.requests.send(Request::RunGitAction(input));
    }

    /// Fetches the page of a thread's conversation before `cursor`. It
    /// arrives as [`Event::OlderPage`].
    pub fn load_older(&self, thread: ThreadId, cursor: String) {
        let _ = self.requests.send(Request::LoadOlder(thread, cursor));
    }

    /// Fetches what a thread's runs changed between two turn counts. It
    /// arrives as [`Event::TurnDiff`].
    pub fn turn_diff(&self, thread: ThreadId, range: (u64, u64)) {
        let _ = self.requests.send(Request::TurnDiff(thread, range));
    }

    /// Fetches a pull request's checks. They arrive as
    /// [`Event::PullRequestChecks`].
    pub fn pull_request_checks(&self, reference: PullRequestRef) {
        let _ = self.requests.send(Request::PullRequestChecks(reference));
    }

    /// Looks up the pull request a typed reference names.
    pub fn resolve_pull_request(
        &self,
        input: PullRequestRefInput,
    ) -> oneshot::Receiver<Result<ResolvedPullRequest, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self
            .requests
            .send(Request::ResolvePullRequestRef(input, reply));
        answer
    }

    /// Asks the server for the page to sign an agent's MCP server in on.
    pub fn mcp_sign_in_start(
        &self,
        input: McpSignInStartInput,
    ) -> oneshot::Receiver<Result<McpSignInStartResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::McpSignInStart(input, reply));
        answer
    }

    /// Hands the server the address the browser landed on after approving
    /// an MCP server's sign-in.
    pub fn mcp_sign_in_complete(
        &self,
        input: McpSignInCompleteInput,
    ) -> oneshot::Receiver<Result<McpSignInCompleteResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::McpSignInComplete(input, reply));
        answer
    }

    /// Checks a pull request's branch out for a new thread.
    pub fn prepare_pull_request_thread(
        &self,
        input: PreparePullRequestThreadInput,
    ) -> oneshot::Receiver<Result<PreparePullRequestThreadResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self
            .requests
            .send(Request::PreparePullRequestThread(input, reply));
        answer
    }

    /// Changes a project. A failure arrives as [`Event::CommandFailed`].
    pub fn mutate_project(&self, mutation: ProjectMutation) {
        let _ = self.requests.send(Request::MutateProject(mutation));
    }

    /// Changes a scheduled task. The answer says whether the server took
    /// it.
    pub fn scheduled_task(&self, call: ScheduledTaskCall) -> oneshot::Receiver<Result<(), String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::ScheduledTask(call, reply));
        answer
    }

    /// Lists the branches of the repository `cwd` is in, for a caller of
    /// its own rather than the branch picker.
    pub fn find_refs(&self, cwd: String) -> oneshot::Receiver<Result<ListRefsResult, String>> {
        let (reply, answer) = oneshot::channel();
        let _ = self.requests.send(Request::FindRefs(cwd, reply));
        answer
    }

    /// Starts a thread. Success arrives as [`Event::Launched`], and a failure
    /// as [`Event::CommandFailed`].
    pub fn launch(&self, launch: LaunchThread, images: Vec<Outgoing>) {
        let _ = self
            .requests
            .send(Request::Launch(Box::new(launch), images));
    }
}

async fn run(
    endpoint: &Endpoint,
    events: &mpsc::UnboundedSender<Event>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    presence: &mut watch::Receiver<Presence>,
) {
    // Kept across connections, so a reconnect picks the thread up again.
    let mut open = None;
    let mut device = Watched::default();
    let mut terminals = terminals::Terminals::default();
    let mut setup = Vec::new();
    loop {
        // A send fails only once the receiver is gone, and then `start` stops this loop.
        let _ = events.send(Event::Status(ConnectionStatus::Connecting));
        let reason = match Connection::connect(endpoint).await {
            Ok(connection) => {
                let reporter = connection.clone();
                let session = session(
                    connection,
                    endpoint,
                    events,
                    requests,
                    &mut open,
                    &mut device,
                    &mut terminals,
                    &mut setup,
                );
                tokio::select! {
                    reason = session => reason,
                    never = report_presence(&reporter, presence) => match never {},
                }
            }
            Err(ConnectError::Refused { status: 401, .. }) => {
                let _ = events.send(Event::Status(ConnectionStatus::Unauthorized));
                return;
            }
            Err(error) => error.to_string(),
        };
        let _ = events.send(Event::Status(ConnectionStatus::Disconnected(reason)));
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// Keeps the server told how the window is for as long as the connection
/// lasts: at once, then every interval and soon after each change.
async fn report_presence(
    connection: &Connection,
    presence: &mut watch::Receiver<Presence>,
) -> Infallible {
    let mut tick = tokio::time::interval(activity::REPORT_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => report_activity(connection, &presence.borrow_and_update()),
            changed = presence.changed() => match changed {
                Ok(()) => tick.reset_after(activity::REPORT_DEBOUNCE),
                // The window is gone, and the backend goes with it.
                Err(_) => std::future::pending().await,
            },
        }
    }
}

/// Tells the server how the window is. The answer is not waited for: the
/// next report replaces this one.
fn report_activity(connection: &Connection, presence: &Presence) {
    let report = presence.report(Instant::now(), Timestamp::now());
    let connection = connection.clone();
    tokio::spawn(async move {
        let call = connection.call::<serde_json::Value>(REPORT_CLIENT_ACTIVITY, report);
        let _ = tokio::time::timeout(activity::REPORT_TIMEOUT, call).await;
    });
}

/// Follows the shell and the open thread over one connection and returns why
/// it ended.
// What a session keeps across reconnects comes in one argument each.
#[allow(clippy::too_many_arguments)]
async fn session(
    connection: Connection,
    endpoint: &Endpoint,
    events: &mpsc::UnboundedSender<Event>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    open: &mut Option<ThreadId>,
    device: &mut Watched,
    terminals: &mut terminals::Terminals,
    setup: &mut Vec<String>,
) -> String {
    // Each session starts from full snapshots, which replace what the UI
    // holds, so nothing has to be resumed after a reconnect.
    let input = SubscribeShellInput {
        request_completion_marker: Some(true),
        ..Default::default()
    };
    let mut shell = match connection.subscribe::<ShellStreamItem>(SUBSCRIBE_SHELL, input) {
        Ok(items) => items,
        Err(error) => return error.to_string(),
    };
    let mut thread = match follow(&connection, open.as_ref()) {
        Ok(thread) => thread,
        Err(error) => return error.to_string(),
    };
    let _ = events.send(Event::Status(ConnectionStatus::Connected));
    // A server without terminals refuses the list; nothing else depends on it.
    let mut terminal_metadata = connection
        .subscribe::<MetadataEvent>(SUBSCRIBE_TERMINAL_METADATA, serde_json::json!({}))
        .ok();
    terminals.connect(&connection, events);
    // The text search out now. Aborting it drops its call, which stops it
    // on the server.
    let mut _content_search: Option<AbortOnDrop> = None;
    // Dropped with the session, which ends its stream.
    let mut _suggestions = follow_suggestions(&connection, events, open.as_ref());
    // Dropped with the session, which ends their streams.
    let mut _setup = follow_provider_setup(&connection, events, setup);
    let mut device_states = connection
        .subscribe::<DeviceServiceState>(SUBSCRIBE_DEVICE_STATE, serde_json::json!({}))
        .ok();
    // The config comes first, then each change to the providers and their
    // usage limits.
    let mut config = connection
        .subscribe::<ConfigStreamEvent>(SUBSCRIBE_SERVER_CONFIG, serde_json::json!({}))
        .ok();
    // A server without scheduled tasks refuses the stream; nothing else
    // depends on it.
    let mut scheduled = connection
        .subscribe::<ScheduledTaskList>(SUBSCRIBE_SCHEDULED_TASKS, serde_json::json!({}))
        .ok();
    if scheduled.is_none() {
        let _ = events.send(Event::ScheduledTasksUnavailable);
    }

    loop {
        tokio::select! {
            item = shell.next() => match item {
                Some(Ok(item)) => {
                    let _ = events.send(Event::Shell(item));
                }
                // One row tern cannot read should not cost the rest of the list.
                Some(Err(RpcError::Decode(error))) => eprintln!("skipped a shell item: {error}"),
                Some(Err(error)) => return error.to_string(),
                None => return "the server ended the shell stream".to_owned(),
            },
            item = next(&mut thread) => {
                let Some(id) = open.clone() else { continue };
                match item {
                    Some(Ok(item)) => {
                        let _ = events.send(Event::Thread(id, item));
                    }
                    Some(Err(RpcError::Decode(error))) => eprintln!("skipped a thread item: {error}"),
                    Some(Err(error @ RpcError::Closed(_))) => return error.to_string(),
                    // The server refused or ended this one stream, as it does for
                    // a thread that no longer exists. The connection is fine.
                    Some(Err(error)) => {
                        thread = None;
                        let _ = events.send(Event::ThreadClosed(id, error.to_string()));
                    }
                    None => {
                        thread = None;
                        let reason = "the server ended the thread stream".to_owned();
                        let _ = events.send(Event::ThreadClosed(id, reason));
                    }
                }
            },
            Some(state) = next_device_state(&mut device_states) => match state {
                Ok(state) => {
                    if let Some(base) = &state.hub_base_path {
                        device.hub_base_path = base.clone();
                    }
                    let _ = events.send(Event::DeviceState(state));
                }
                // A server without devices refuses the stream; nothing else depends on it.
                Err(_) => device_states = None,
            },
            Some(event) = next_config(&mut config) => match event {
                Ok(ConfigStreamEvent::Snapshot { config }) => {
                    let _ = events.send(Event::Config(*config));
                }
                Ok(ConfigStreamEvent::ProviderStatuses { payload }) => {
                    let _ = events.send(Event::Providers(payload.providers));
                }
                Ok(ConfigStreamEvent::SettingsUpdated { payload }) => {
                    let _ = events.send(Event::Settings(payload.settings));
                }
                Ok(ConfigStreamEvent::Other) => {}
                Err(RpcError::Decode(error)) => eprintln!("skipped a config item: {error}"),
                // The rest of the session does not depend on it.
                Err(error) => {
                    eprintln!("the config stream ended: {error}");
                    config = None;
                }
            },
            Some(list) = next_scheduled(&mut scheduled) => match list {
                Ok(list) => {
                    let _ = events.send(Event::ScheduledTasks(list));
                }
                Err(RpcError::Decode(error)) => eprintln!("skipped a scheduled task list: {error}"),
                Err(error) => {
                    eprintln!("the scheduled task stream ended: {error}");
                    scheduled = None;
                    let _ = events.send(Event::ScheduledTasksUnavailable);
                }
            },
            Some(event) = next_terminal_metadata(&mut terminal_metadata) => match event {
                Ok(event) => {
                    let _ = events.send(Event::TerminalMetadata(event));
                }
                Err(RpcError::Decode(error)) => eprintln!("skipped a terminal list item: {error}"),
                Err(_) => terminal_metadata = None,
            },
            Some(request) = requests.recv() => match request {
                Request::AttachTerminal(input) => terminals.attach(&connection, input, events),
                Request::WriteTerminal(input) => terminals.write(input),
                Request::ResizeTerminal(input) => terminals.resize(input),
                Request::CloseTerminal(thread, terminal) => {
                    terminals.close(&connection, thread, terminal);
                }
                Request::WatchDevice(id) => device.watch(endpoint, id, events),
                Request::WatchProviderSetup(instances) => {
                    if *setup != instances {
                        // Dropping the old streams interrupts them on the server.
                        _setup = follow_provider_setup(&connection, events, &instances);
                        *setup = instances;
                    }
                }
                Request::ProviderSetup(call, reply) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = provider_setup(&connection, &events, call).await;
                        let _ = reply.send(result);
                    });
                }
                Request::DeviceInput(message) => device.send(message),
                Request::Device(call, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = match call {
                            DeviceCall::Configure(input) => {
                                connection.call::<serde_json::Value>(DEVICE_CONFIGURE, input).await
                            }
                            DeviceCall::List(input) => {
                                connection.call::<serde_json::Value>(DEVICE_LIST, input).await
                            }
                            DeviceCall::Open(input) => {
                                connection.call::<serde_json::Value>(DEVICE_OPEN, input).await
                            }
                            DeviceCall::Close(input) => {
                                connection.call::<serde_json::Value>(DEVICE_CLOSE, input).await
                            }
                            DeviceCall::Shutdown(input) => {
                                connection.call::<serde_json::Value>(DEVICE_SHUTDOWN, input).await
                            }
                        };
                        let _ = reply.send(result.map(drop).map_err(DeviceCallError::from));
                    });
                }
                Request::Open(id) => {
                    // Dropping the old subscription interrupts its stream on the server.
                    thread = match follow(&connection, id.as_ref()) {
                        Ok(thread) => thread,
                        Err(error) => return error.to_string(),
                    };
                    _suggestions = follow_suggestions(&connection, events, id.as_ref());
                    *open = id;
                }
                Request::FollowOutput(thread, item) => {
                    let input = SubscribeCommandOutputInput {
                        thread_id: thread.clone(),
                        item_id: item.clone(),
                    };
                    let mut frames = match connection
                        .subscribe::<CommandOutputFrame>(SUBSCRIBE_COMMAND_OUTPUT, input)
                    {
                        Ok(frames) => frames,
                        Err(error) => return error.to_string(),
                    };
                    let events = events.clone();
                    tokio::spawn(async move {
                        // The stream ends with the command, or with the connection.
                        while let Some(Ok(frame)) = frames.next().await {
                            let event = Event::CommandOutput(thread.clone(), item.clone(), frame);
                            if events.send(event).is_err() {
                                break;
                            }
                        }
                    });
                }
                Request::LoadAttachment(id) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        let result = attachment_bytes(&connection, &endpoint, &id).await;
                        let _ = events.send(Event::AttachmentBytes(id, result));
                    });
                }
                Request::LoadOlder(thread, cursor) => {
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        let result = older_page(&endpoint, &thread, &cursor).await;
                        let _ = events.send(Event::OlderPage { thread, cursor, result });
                    });
                }
                Request::ScheduledTask(call, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = match call {
                            ScheduledTaskCall::Upsert(input) => connection
                                .call::<ScheduledTaskResult>(UPSERT_SCHEDULED_TASK, *input)
                                .await
                                .map(drop),
                            ScheduledTaskCall::SetEnabled(input) => connection
                                .call::<ScheduledTaskResult>(SET_SCHEDULED_TASK_ENABLED, input)
                                .await
                                .map(drop),
                            ScheduledTaskCall::Delete(input) => connection
                                .call::<serde_json::Value>(DELETE_SCHEDULED_TASK, input)
                                .await
                                .map(drop),
                            ScheduledTaskCall::RunNow(input) => connection
                                .call::<ScheduledTaskResult>(RUN_SCHEDULED_TASK_NOW, input)
                                .await
                                .map(drop),
                        };
                        let _ = reply.send(result.map_err(|error| error.to_string()));
                    });
                }
                Request::GetArchived => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<ArchivedShellSnapshot>(GET_ARCHIVED_SHELL, serde_json::json!({}))
                            .await;
                        let event = match result {
                            Ok(snapshot) => Event::Archived(snapshot),
                            Err(error) => Event::CommandFailed(error.to_string()),
                        };
                        let _ = events.send(event);
                    });
                }
                Request::ReadFile { cwd, path, line } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = ReadFileInput {
                            cwd,
                            relative_path: path.clone(),
                        };
                        let result = connection
                            .call::<ReadFileResult>(READ_FILE, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::FileRead { path, line, result });
                    });
                }
                Request::TurnDiff(thread, range) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = GetTurnDiffInput {
                            thread_id: thread.clone(),
                            from_turn_count: range.0,
                            to_turn_count: range.1,
                        };
                        let result = connection
                            .call::<TurnDiff>(GET_TURN_DIFF, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::TurnDiff { thread, range, result });
                    });
                }
                Request::RefreshLimits => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<serde_json::Value>(REFRESH_PROVIDERS, RefreshProvidersInput::limits())
                            .await
                            .map(drop)
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::LimitsRefreshed(result));
                    });
                }
                Request::RefreshProviders(instance) => {
                    refresh_providers(&connection, events, RefreshProvidersInput::status(instance));
                }
                Request::RecheckSignIn(instance) => {
                    refresh_providers(&connection, events, RefreshProvidersInput::sign_in(instance));
                }
                Request::ConsumeResetCredit(input) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<ConsumeResetCreditResult>(CONSUME_RESET_CREDIT, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::ResetCreditUsed(result));
                    });
                }
                Request::UpdateSettings(input) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<ServerSettings>(UPDATE_SETTINGS, input)
                            .await;
                        let event = match result {
                            Ok(settings) => Event::Settings(settings),
                            Err(error) => Event::CommandFailed(error.to_string()),
                        };
                        let _ = events.send(event);
                    });
                }
                Request::Browse(path) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = BrowseInput {
                            partial_path: path.clone(),
                        };
                        let result = connection
                            .call::<BrowseResult>(FILESYSTEM_BROWSE, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::Folders(path, result));
                    });
                }
                Request::PullRequestChecks(reference) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<Option<PullRequestChecks>>(
                                PULL_REQUESTS_CHECKS,
                                reference.clone(),
                            )
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::PullRequestChecks(reference, result));
                    });
                }
                Request::McpSignInStart(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<McpSignInStartResult>(MCP_SIGN_IN_START, input)
                            .await
                            .map_err(|error| sign_in_error(&error));
                        let _ = reply.send(result);
                    });
                }
                Request::McpSignInComplete(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<McpSignInCompleteResult>(MCP_SIGN_IN_COMPLETE, input)
                            .await
                            .map_err(|error| sign_in_error(&error));
                        let _ = reply.send(result);
                    });
                }
                Request::ResolvePullRequestRef(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<ResolvePullRequestResult>(GIT_RESOLVE_PULL_REQUEST, input)
                            .await
                            .map(|result| result.pull_request)
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::PreparePullRequestThread(input, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<PreparePullRequestThreadResult>(
                                GIT_PREPARE_PULL_REQUEST_THREAD,
                                input,
                            )
                            .await
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::SearchEntries { cwd, query } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = SearchEntriesInput {
                            cwd: cwd.clone(),
                            query: query.clone(),
                            limit: tern_core::file_picker::RESULT_LIMIT,
                            kind: Some(EntryKind::File),
                        };
                        let result = connection
                            .call::<SearchEntriesResult>(SEARCH_ENTRIES, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::Entries { cwd, query, result });
                    });
                }
                Request::SearchContents(ticket, input) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    _content_search = Some(AbortOnDrop(tokio::spawn(async move {
                        let result = connection
                            .call::<SearchContentsResult>(SEARCH_CONTENTS, input)
                            .await
                            .map_err(|error| project_search::Failure::from_rpc(&error));
                        let _ = events.send(Event::ContentsFound { ticket, result });
                    })));
                }
                Request::CancelContentSearch => _content_search = None,
                Request::FindRefs(cwd, reply) => {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let input = ListRefsInput {
                            cwd,
                            limit: Some(LIST_REFS_MAX_LIMIT),
                        };
                        let result = connection
                            .call::<ListRefsResult>(VCS_LIST_REFS, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = reply.send(result);
                    });
                }
                Request::ListRefs(cwd) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = ListRefsInput {
                            cwd: cwd.clone(),
                            limit: Some(LIST_REFS_MAX_LIMIT),
                        };
                        let result = connection
                            .call::<ListRefsResult>(VCS_LIST_REFS, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::Refs(cwd, result));
                    });
                }
                Request::GitStatus(cwd) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = StatusInput { cwd: cwd.clone() };
                        let result = connection
                            .call::<VcsStatus>(VCS_REFRESH_STATUS, input)
                            .await
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::GitStatus(cwd, result));
                    });
                }
                Request::RunGitAction(input) => {
                    let action_id = input.action_id.clone();
                    let mut steps = match connection
                        .subscribe::<ActionProgressEvent>(GIT_RUN_STACKED_ACTION, input)
                    {
                        Ok(steps) => steps,
                        Err(error) => return error.to_string(),
                    };
                    let events = events.clone();
                    tokio::spawn(async move {
                        let mut error = None;
                        while let Some(step) = steps.next().await {
                            match step {
                                Ok(step) => {
                                    let _ = events.send(Event::GitProgress(step));
                                }
                                // A step tern cannot read leaves the rest to follow.
                                Err(RpcError::Decode(reason)) => {
                                    eprintln!("skipped a Git action step: {reason}");
                                }
                                Err(reason) => error = Some(reason.to_string()),
                            }
                        }
                        let _ = events.send(Event::GitActionEnded { action_id, error });
                    });
                }
                Request::SwitchRef { cwd, ref_name } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<SwitchRefResult>(VCS_SWITCH_REF, SwitchRefInput { cwd, ref_name })
                            .await
                            .map(|result| result.ref_name)
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::CheckedOut(result));
                    });
                }
                Request::CreateRef { cwd, ref_name } => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = CreateRefInput {
                            cwd,
                            ref_name,
                            switch_ref: true,
                        };
                        let result = connection
                            .call::<CreateRefResult>(VCS_CREATE_REF, input)
                            .await
                            .map(|result| Some(result.ref_name))
                            .map_err(|error| error.to_string());
                        let _ = events.send(Event::CheckedOut(result));
                    });
                }
                Request::SearchThreads(query) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = SearchThreadsInput {
                            query: query.clone(),
                        };
                        let matches = connection
                            .call::<SearchThreadsResult>(SEARCH_THREADS, input)
                            .await
                            .map(|result| result.matches)
                            .unwrap_or_default();
                        let _ = events.send(Event::SearchResults(query, matches));
                    });
                }
                Request::GetTurnItem(thread, item) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let input = GetTurnItemInput {
                            thread_id: thread.clone(),
                            item_id: item,
                        };
                        match connection.call::<GetTurnItemResult>(GET_TURN_ITEM, input).await {
                            Ok(GetTurnItemResult { item: Some(item) }) => {
                                let _ = events.send(Event::TurnItem(thread, Box::new(item)));
                            }
                            // The item is gone, and so is its row.
                            Ok(GetTurnItemResult { item: None }) => {}
                            Err(error) => {
                                let _ = events.send(Event::CommandFailed(error.to_string()));
                            }
                        }
                    });
                }
                Request::MutateProject(mutation) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        let result = connection
                            .call::<serde_json::Value>(PROJECTS_MUTATE, mutation)
                            .await;
                        if let Err(error) = result {
                            let _ = events.send(Event::CommandFailed(error.to_string()));
                        }
                    });
                }
                Request::Launch(mut launch, images) => {
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        // Stored under the thread's id before the thread exists, as the web does.
                        let stored = persist(
                            &connection,
                            &endpoint,
                            launch.thread_id.clone(),
                            launch.initial_message.message_id.clone(),
                            images,
                        )
                        .await;
                        match stored {
                            Ok((stored, records)) => {
                                let message = &mut launch.initial_message;
                                message.attachments = stored;
                                add_records(&mut message.context, records);
                            }
                            Err(error) => {
                                let _ = events.send(Event::CommandFailed(error.to_string()));
                                return;
                            }
                        }
                        let event = match connection
                            .call::<LaunchResult>(LAUNCH_THREAD, launch)
                            .await
                        {
                            Ok(result) => Event::Launched(result.thread_id),
                            Err(error) => Event::CommandFailed(error.to_string()),
                        };
                        let _ = events.send(event);
                    });
                }
                Request::Dispatch(mut command, images, before) => {
                    // Run beside the streams, so a slow command holds up no update.
                    let connection = connection.clone();
                    let events = events.clone();
                    let endpoint = endpoint.clone();
                    tokio::spawn(async move {
                        if let Command::MessageDispatch {
                            thread_id,
                            message_id,
                            attachments,
                            context,
                            ..
                        } = &mut command
                        {
                            let stored = persist(
                                &connection,
                                &endpoint,
                                thread_id.clone(),
                                message_id.clone(),
                                images,
                            )
                            .await;
                            match stored {
                                Ok((stored, records)) => {
                                    *attachments = stored;
                                    add_records(context, records);
                                }
                                Err(error) => {
                                    let _ = events.send(Event::CommandFailed(error.to_string()));
                                    return;
                                }
                            }
                        }
                        for first in before {
                            let result = connection
                                .call::<DispatchResult>(DISPATCH_COMMAND, first)
                                .await;
                            if let Err(error) = result {
                                let _ = events.send(Event::CommandFailed(error.to_string()));
                                return;
                            }
                        }
                        let result = connection
                            .call::<DispatchResult>(DISPATCH_COMMAND, command)
                            .await;
                        if let Err(error) = result {
                            let _ = events.send(Event::CommandFailed(error.to_string()));
                        }
                    });
                }
            },
        }
    }
}

/// Adds the records of a message's attachment chips to its context.
fn add_records(context: &mut Option<MessageContext>, records: Vec<ContextRecord>) {
    if records.is_empty() {
        return;
    }
    context
        .get_or_insert(MessageContext {
            version: 1,
            records: Vec::new(),
        })
        .records
        .extend(records);
}

/// Stores what goes with a message and returns what to attach to it, in the
/// order it was attached, with the records of its chips: images inline with
/// `assets.persistChatAttachments`, other files each uploaded to a URL the
/// server hands out. Nothing to store is nothing to attach.
async fn persist(
    connection: &Connection,
    endpoint: &Endpoint,
    thread_id: ThreadId,
    message_id: MessageId,
    outgoing: Vec<Outgoing>,
) -> Result<(Vec<serde_json::Value>, Vec<ContextRecord>), String> {
    let (attachments, chips): (Vec<Attachment>, Vec<_>) = outgoing
        .into_iter()
        .map(|outgoing| (outgoing.attachment, outgoing.chip))
        .unzip();
    let images: Vec<ImageUpload> = attachments
        .iter()
        .filter_map(|attachment| match attachment {
            Attachment::Image(image) => Some(image.clone()),
            Attachment::File(_) => None,
        })
        .collect();
    let mut stored_images = if images.is_empty() {
        Vec::new()
    } else {
        let input = PersistChatAttachments {
            thread_id,
            message_id,
            attachments: images,
        };
        let stored: PersistedAttachments = connection
            .call(PERSIST_CHAT_ATTACHMENTS, input)
            .await
            .map_err(|error| error.to_string())?;
        stored.attachments
    }
    .into_iter();
    let mut stored = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        match attachment {
            Attachment::Image(_) => stored.extend(stored_images.next()),
            Attachment::File(file) => stored.push(upload(connection, endpoint, file).await?),
        }
    }
    let records = composer_attachments::context_records(chips, &stored);
    Ok((stored, records))
}

/// Fetches the bytes of the stored attachment `id` from the URL the server
/// hands out for it.
async fn attachment_bytes(
    connection: &Connection,
    endpoint: &Endpoint,
    id: &str,
) -> Result<Vec<u8>, String> {
    let url: AssetUrl = connection
        .call(CREATE_ASSET_URL, CreateAssetUrlInput::attachment(id))
        .await
        .map_err(|error| error.to_string())?;
    let target = format!("{}{}", http_origin(&endpoint.origin), url.relative_url);
    let token = endpoint.bearer_token.clone();
    // ureq blocks, so the request runs off the runtime's threads.
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut response = agent
            .get(&target)
            .header("authorization", &format!("Bearer {token}"))
            .call()
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the server answered {}", response.status()));
        }
        response
            .body_mut()
            .with_config()
            .limit(ATTACHMENT_LIMIT)
            .read_to_vec()
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Uploads a file and returns the attachment that names it.
async fn upload(
    connection: &Connection,
    endpoint: &Endpoint,
    file: FileUpload,
) -> Result<serde_json::Value, String> {
    let url: UploadUrl = connection
        .call(CREATE_UPLOAD_URL, CreateUploadUrlInput::file(&file))
        .await
        .map_err(|error| format!("{}: {error}", file.name))?;
    let target = format!("{}{}", http_origin(&endpoint.origin), url.relative_url);
    let token = endpoint.bearer_token.clone();
    // ureq blocks, so the upload runs off the runtime's threads.
    let file = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let response = agent
            .post(&target)
            .header("authorization", &format!("Bearer {token}"))
            .header("content-type", &file.mime_type)
            .send(&file.bytes[..])
            .map_err(|error| format!("{}: {error}", file.name))?;
        if !response.status().is_success() {
            return Err(format!(
                "{}: the upload answered {}",
                file.name,
                response.status()
            ));
        }
        Ok(file)
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(file_attachment(&url.attachment_id, &file))
}

/// Reads the page of `thread` before `cursor`. The server serves it over
/// HTTP only.
async fn older_page(
    endpoint: &Endpoint,
    thread: &ThreadId,
    cursor: &str,
) -> Result<ThreadHistoryPage, String> {
    let target = format!(
        "{}/api/orchestration/threads/{}/{THREAD_HISTORY_PATH}",
        http_origin(&endpoint.origin),
        thread.as_str(),
    );
    let token = endpoint.bearer_token.clone();
    let cursor = cursor.to_owned();
    // ureq blocks, so the request runs off the runtime's threads.
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(HISTORY_TIMEOUT))
            .build()
            .into();
        let mut response = agent
            .get(&target)
            .query("cursor", &cursor)
            .header("authorization", &format!("Bearer {token}"))
            .header(
                ORCHESTRATION_PROTOCOL_HEADER,
                &tern_protocol::ORCHESTRATION_PROTOCOL_VERSION.to_string(),
            )
            .call()
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the server answered {}", response.status()));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(HISTORY_LIMIT)
            .read_to_vec()
            .map_err(|error| error.to_string())?;
        serde_json::from_slice(&body).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The HTTP origin of a server tern reaches at `origin` over WebSocket.
/// Asks the server to check providers again with `input`. The end arrives
/// as [`Event::ProvidersRefreshed`].
fn refresh_providers(
    connection: &Connection,
    events: &mpsc::UnboundedSender<Event>,
    input: RefreshProvidersInput,
) {
    let connection = connection.clone();
    let events = events.clone();
    tokio::spawn(async move {
        let result = connection
            .call::<serde_json::Value>(REFRESH_PROVIDERS, input)
            .await
            .map(drop)
            .map_err(|error| error.to_string());
        let _ = events.send(Event::ProvidersRefreshed(result));
    });
}

fn http_origin(origin: &str) -> String {
    origin
        .trim_end_matches('/')
        .replacen("wss://", "https://", 1)
        .replacen("ws://", "http://", 1)
}

/// Forwards the prompt suggestions of `thread` until the returned task is
/// dropped. A server without suggestions ends the stream, which is fine.
fn follow_suggestions(
    connection: &Connection,
    events: &mpsc::UnboundedSender<Event>,
    thread: Option<&ThreadId>,
) -> Option<AbortOnDrop> {
    let thread = thread?.clone();
    let input = SubscribePromptSuggestionInput {
        thread_id: thread.clone(),
    };
    let mut stream = connection
        .subscribe::<Option<PromptSuggestion>>(SUBSCRIBE_PROMPT_SUGGESTION, input)
        .ok()?;
    let events = events.clone();
    let _ = events.send(Event::PromptSuggestion(thread.clone(), None));
    Some(AbortOnDrop(tokio::spawn(async move {
        while let Some(Ok(suggestion)) = stream.next().await {
            let _ = events.send(Event::PromptSuggestion(thread.clone(), suggestion));
        }
    })))
}

/// Forwards the sign-in and install states of `instances` until the
/// returned tasks are dropped. A provider the server does not set up
/// refuses its streams, which leaves it without a state.
fn follow_provider_setup(
    connection: &Connection,
    events: &mpsc::UnboundedSender<Event>,
    instances: &[String],
) -> Vec<AbortOnDrop> {
    let mut tasks = Vec::new();
    for instance in instances {
        let input = SetupInput {
            instance_id: instance.clone(),
        };
        if let Ok(mut stream) = connection.subscribe::<AuthState>(AUTH_SUBSCRIBE, &input) {
            let (events, instance) = (events.clone(), instance.clone());
            tasks.push(AbortOnDrop(tokio::spawn(async move {
                while let Some(Ok(state)) = stream.next().await {
                    let _ = events.send(Event::ProviderAuth(instance.clone(), state));
                }
            })));
        }
        if let Ok(mut stream) = connection.subscribe::<InstallState>(INSTALL_SUBSCRIBE, &input) {
            let (events, instance) = (events.clone(), instance.clone());
            tasks.push(AbortOnDrop(tokio::spawn(async move {
                while let Some(Ok(state)) = stream.next().await {
                    let _ = events.send(Event::ProviderInstall(instance.clone(), state));
                }
            })));
        }
    }
    tasks
}

/// Takes a step of setting a provider up and passes on the state the server
/// answers with, so the card shows it before the stream does.
async fn provider_setup(
    connection: &Connection,
    events: &mpsc::UnboundedSender<Event>,
    call: SetupCall,
) -> Result<(), String> {
    async fn auth(
        connection: &Connection,
        events: &mpsc::UnboundedSender<Event>,
        tag: &str,
        input: serde_json::Value,
    ) -> Result<(), String> {
        let state = connection
            .call::<AuthState>(tag, input)
            .await
            .map_err(|error| sign_in_error(&error))?;
        let _ = events.send(Event::ProviderAuth(state.instance_id.clone(), state));
        Ok(())
    }
    async fn install(
        connection: &Connection,
        events: &mpsc::UnboundedSender<Event>,
        tag: &str,
        instance: String,
        input: serde_json::Value,
    ) -> Result<(), String> {
        let state = connection
            .call::<InstallState>(tag, input)
            .await
            .map_err(|error| sign_in_error(&error))?;
        let _ = events.send(Event::ProviderInstall(instance, state));
        Ok(())
    }
    let value = |input: Result<serde_json::Value, serde_json::Error>| {
        input.map_err(|error| error.to_string())
    };
    use serde_json::to_value;
    match call {
        SetupCall::SignIn(input) => {
            auth(connection, events, AUTH_START, value(to_value(input))?).await
        }
        SetupCall::Respond(input) => {
            auth(connection, events, AUTH_RESPOND, value(to_value(input))?).await
        }
        SetupCall::CancelSignIn(input) => {
            auth(connection, events, AUTH_CANCEL, value(to_value(input))?).await
        }
        SetupCall::RemoveAccount(input) => {
            auth(
                connection,
                events,
                AUTH_REMOVE_METHOD,
                value(to_value(input))?,
            )
            .await
        }
        SetupCall::SignOut(input) => {
            auth(connection, events, AUTH_LOGOUT, value(to_value(input))?).await
        }
        SetupCall::Install(input) => {
            let instance = input.instance_id.clone();
            install(
                connection,
                events,
                INSTALL_START,
                instance,
                value(to_value(input))?,
            )
            .await
        }
        SetupCall::CancelInstall(input) => {
            let instance = input.instance_id.clone();
            install(
                connection,
                events,
                INSTALL_CANCEL,
                instance,
                value(to_value(input))?,
            )
            .await
        }
        SetupCall::RemoveInstall(input) => {
            let instance = input.instance_id.clone();
            install(
                connection,
                events,
                INSTALL_REMOVE,
                instance,
                value(to_value(input))?,
            )
            .await
        }
    }
}

/// The next item of the config stream, or forever none when there is none.
async fn next_config(
    config: &mut Option<Subscription<ConfigStreamEvent>>,
) -> Option<Result<ConfigStreamEvent, RpcError>> {
    if let Some(stream) = config {
        if let Some(item) = stream.next().await {
            return Some(item);
        }
        // An ended stream answers no more; wait on the others.
        *config = None;
    }
    std::future::pending().await
}

/// The next device state, or forever none when there is no stream.
async fn next_scheduled(
    stream: &mut Option<Subscription<ScheduledTaskList>>,
) -> Option<Result<ScheduledTaskList, RpcError>> {
    if let Some(lists) = stream {
        if let Some(list) = lists.next().await {
            return Some(list);
        }
        *stream = None;
    }
    std::future::pending().await
}

async fn next_terminal_metadata(
    stream: &mut Option<Subscription<MetadataEvent>>,
) -> Option<Result<MetadataEvent, RpcError>> {
    if let Some(items) = stream {
        if let Some(item) = items.next().await {
            return Some(item);
        }
        *stream = None;
    }
    std::future::pending().await
}

async fn next_device_state(
    states: &mut Option<Subscription<DeviceServiceState>>,
) -> Option<Result<DeviceServiceState, RpcError>> {
    match states {
        Some(states) => states.next().await,
        None => std::future::pending().await,
    }
}

/// The device being followed, kept across connections like the open thread.
pub struct Watched {
    // Only the macOS device stream reads it.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    hub_base_path: String,
    id: Option<Watch>,
    #[cfg(target_os = "macos")]
    stream: Option<crate::device_stream::DeviceStream>,
}

impl Default for Watched {
    fn default() -> Self {
        Self {
            hub_base_path: "/api/device-hub".into(),
            id: None,
            #[cfg(target_os = "macos")]
            stream: None,
        }
    }
}

impl Watched {
    fn watch(
        &mut self,
        endpoint: &Endpoint,
        id: Option<Watch>,
        events: &mpsc::UnboundedSender<Event>,
    ) {
        if self.id == id {
            return;
        }
        self.id = id.clone();
        #[cfg(target_os = "macos")]
        {
            // Dropping the old stream stops it before the new one starts.
            self.stream = None;
            self.stream = id.map(|watch| {
                crate::device_stream::DeviceStream::start(
                    endpoint,
                    &self.hub_base_path,
                    watch.device,
                    watch.platform,
                    events.clone(),
                )
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (endpoint, events);
    }

    fn send(&self, message: Vec<u8>) {
        #[cfg(target_os = "macos")]
        if let Some(stream) = &self.stream {
            stream.send(message);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = message;
    }
}

/// A task that stops when its handle goes, so a stream it reads closes too.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn follow(
    connection: &Connection,
    thread: Option<&ThreadId>,
) -> Result<Option<Subscription<ThreadStreamItem>>, RpcError> {
    thread
        .map(|id| {
            let input = SubscribeThreadInput {
                thread_id: id.clone(),
                after_sequence: None,
                request_completion_marker: Some(true),
                // A long thread opens with its recent rows; older ones load on scroll.
                accept_bounded_snapshot: Some(true),
            };
            connection.subscribe(SUBSCRIBE_THREAD, input)
        })
        .transpose()
}

/// The next item of the open thread's stream. Waits forever while no thread
/// is open, so the caller's `select!` only hears from the other sources.
async fn next(
    thread: &mut Option<Subscription<ThreadStreamItem>>,
) -> Option<Result<ThreadStreamItem, RpcError>> {
    match thread {
        Some(thread) => thread.next().await,
        None => std::future::pending().await,
    }
}

/// What a failed MCP sign-in or provider setup says: the server's `detail`,
/// which is safe to show and never holds the address or a code, else the
/// error.
fn sign_in_error(error: &RpcError) -> String {
    match error {
        RpcError::Failed(value) => value
            .get("detail")
            .and_then(serde_json::Value::as_str)
            .filter(|detail| !detail.trim().is_empty())
            .map_or_else(|| error.to_string(), str::to_owned),
        error => error.to_string(),
    }
}
