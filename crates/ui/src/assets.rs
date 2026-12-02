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
        ArrowLeftRight,
        ArrowUpRight,
        Bot,
        Brain,
        CalendarClock,
        CircleAlert,
        CircleDashed,
        CircleDot,
        CircleSlash,
        CloudUpload,
        CodeXml,
        Container,
        CornerUpRight,
        ExternalLink,
        Eye,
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
        Globe,
        GripHorizontal,
        Hammer,
        House,
        Image,
        KeyRound,
        Keyboard,
        Laptop,
        List,
        ListPlus,
        ListTodo,
        MessageCircle,
        MessageCircleQuestionMark,
        MessagesSquare,
        Minimize2,
        PanelRight,
        Paperclip,
        Pencil,
        PictureInPicture2,
        Redo2,
        Pin,
        Regex,
        RotateCcw,
        Sparkles,
        Search,
        Server,
        ServerOff,
        Shield,
        ShieldAlert,
        ShieldCheck,
        Smartphone,
        SquarePen,
        SquareSlash,
        Terminal,
        TextSearch,
        TextWrap,
        Trash,
        UnfoldHorizontal,
        UserCheck,
        UserPlus,
        UserRound,
        UserRoundX,
        UsersRound,
        WholeWord,
        Workflow,
        Wrench,
        X,
        Zap,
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
