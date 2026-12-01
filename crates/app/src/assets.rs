//! The icons tern draws.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        AppWindow,
        Archive,
        ArchiveRestore,
        ArrowDownToLine,
        CalendarClock,
        CircleDashed,
        CircleDot,
        CircleSlash,
        CloudUpload,
        Container,
        ExternalLink,
        FileDiff,
        FoldHorizontal,
        FolderGit,
        FolderGit2,
        FolderPlus,
        Gauge,
        GitBranch,
        GitBranchPlus,
        GitCommitHorizontal,
        GitFork,
        GitMerge,
        GitPullRequest,
        GitPullRequestClosed,
        GitPullRequestDraft,
        GripHorizontal,
        House,
        Image,
        KeyRound,
        Keyboard,
        Laptop,
        ListTodo,
        MessageCircleQuestionMark,
        MessagesSquare,
        PanelRight,
        Paperclip,
        Pencil,
        PictureInPicture2,
        Pin,
        Regex,
        RotateCcw,
        Sparkles,
        Server,
        ServerOff,
        Shield,
        ShieldAlert,
        ShieldCheck,
        Smartphone,
        SquarePen,
        SquareSlash,
        TextSearch,
        Trash,
        UnfoldHorizontal,
        UserCheck,
        UserRound,
        UserRoundX,
        WholeWord,
        X,
    ]
);

/// The icons GPUI Kit's components draw, and the few more tern draws.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
