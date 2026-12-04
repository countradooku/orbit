//! Assets: GPUI Kit's default icons plus the Lucide icons Orbit uses.
//!
//! Only the listed icons are embedded (borrowed from static storage), not the
//! full 1,800-icon catalog, so the binary and memory stay small.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(pub OrbitIcons, [
    Send, Paperclip, Sparkles, MessageSquare, GitBranch, GitPullRequest, GitCommitHorizontal,
    Terminal, SquarePen, CircleStop, Clock, Hand, CircleDot, FileDiff, ListChecks, Brain, Wrench,
    ShieldCheck, ShieldAlert, Zap, Pencil, Command, Layers, Gauge, FolderPlus, Archive, Pin,
    GitFork, Hourglass, FilePen, FileSearch, Plug, ListTodo, RotateCcw, GitMerge, Orbit,
    CirclePause, Sparkle, AppWindow, SearchCode, Trash, Keyboard,
    // Shell: status glyphs, the deck, tiles, peek.
    CircleDashed, OctagonAlert, LayoutGrid, Reply, ScanSearch, OctagonX, BellRing, MessageCircleQuestionMark, CheckCheck,
    Columns2, Maximize2, Minimize2, SquareX, MousePointerClick, ListFilter, BellOff, Volume2,
    MessageSquarePlus,
    // Teams: mail between teammates.
    Mail,
    // Automations.
    CalendarClock, Package, Sunrise, CircleMinus,
    // Workspaces: files, run targets.
    FolderTree, FileCode, FileImage, FileSpreadsheet, Braces, ListCollapse, AtSign, FlaskConical, FolderClock,
    // Usage: the page, failover, export.
    ChartColumn, ArrowLeftRight, Download,
    // First run, updates and diagnostics.
    Circle, CircleArrowUp, Monitor, LifeBuoy,
    // Hosts: the switcher, adding and sharing.
    Server, Laptop, Share2, KeyRound, RefreshCw, Unplug, FolderUp, House, Wifi, Route,
    // Plugins: the page, the browser, logs, snippets.
    Puzzle, TextQuote, ScrollText, PackagePlus,
    // Terminal: splits, the drawer, jump to latest.
    SquareSplitHorizontal, SquareSplitVertical, PanelBottomClose, ArrowDownToLine,
    // Git and pull requests: thread links, whole-file diffs.
    Link, UnfoldVertical, Video,
    // Composer: what the send button does, starred models.
    ListPlus, CornerUpRight, Play, MessageSquareX, SendToBack, Star,
    // Timeline: attachments and context, the image viewer, code blocks.
    MessagesSquare, SquareTerminal, MessageSquareText, ClipboardPaste, Image, ImageOff, ZoomIn, ZoomOut, TextWrap,
    // Threads and the sidebar: setting up, back and forward, undo, badges, side chats.
    Hammer, ArrowLeft, ArrowRight, Undo2, PinOff, Bot, MailOpen, TextSearch,
    // Appearance: theme cards and the theme editor.
    Upload, Paintbrush, Crosshair, Import,
    // Projects: a new one from scratch, open in an editor.
    FolderGit2, SquareCode,
    // The preview: picking an element, a screenshot for the composer.
    SquareDashedMousePointer, Crop,
    // Projects: the manual order, unarchiving, adding by path.
    ArrowUp, ArrowDown, ArchiveRestore, FolderInput,
    // Pull requests and issues: reactions, labels, reviewers.
    FaceSlightlySmilingPlus, Tag, Users,
    // Pull request lists and pages: order, the sort and group menu, saved
    // views, sections, guides, triage.
    Rows3, ArrowUpDown, SlidersHorizontal, Bookmark, Signpost, Bug, CircleCheckBig,
    // Review: files a pull brought in, a diff cut at the size limit.
    GitPullRequestArrow, TriangleAlert,
    // Settings: rows a managed policy locks.
    Lock,
    // Project icons a project can pick (Settings › Projects › Icon).
    Rocket, Code, Globe, Database, Smartphone, Gamepad2, ShoppingCart, BookOpen, Cpu, Cloud, Box, Leaf,
    Flame, Heart, Music, Camera, Palette, Briefcase, GraduationCap, Shield, Wallet, Map, Coffee,
    // Replies' Markdown: diagrams, math, previews, disclosures, templates,
    // file chips, callouts, media and link menus (Code, Globe, Music, Video
    // above).
    Workflow, Sigma, Eye, FileText, ChevronDown, ChevronRight, ChevronLeft, LayoutTemplate, FileCog,
    FileArchive, Folder, File, Lightbulb, MessageSquareWarning, Info, Pause, Copy,
    ExternalLink, Table,
    // Thread views: the right panel, viewed images, details.
    PanelRight, Images, GripVertical, Accessibility,
    // The sidebar: its edge handle (the card layout's grip and read-only
    // hosts' eye are above).
    PanelLeftOpen,
    // File previews: locked documents, audio, archives, saving, the viewer.
    Rewind, FastForward, Save, FileType, FileMusic, BookOpenText,
    // Hosts: what a host is drawn as (Settings › Hosts › Icon).
    Square, PcCase,
    // Videos played in place: mute, pop out.
    VolumeX, PictureInPicture2,
    // Thread details: a changed file that was added or deleted.
    FilePlus, FileMinus,
]);

/// Orbit's icons first, then GPUI Kit's defaults.
pub struct OrbitAssets;

impl AssetSource for OrbitAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = OrbitIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = OrbitIcons.list(path)?;
        all.extend(gpui_kit::assets::Assets.list(path)?);
        Ok(all)
    }
}

/// The full Lucide catalog's names, for the icons registered above.
pub use gpui_kit::assets::IconName as Lucide;
