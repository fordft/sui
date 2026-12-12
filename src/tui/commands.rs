//! A bounded registry shared by palette, shortcuts, and slash commands.
use super::app::{App, Mode, Tab};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    View(Tab),
    Mode(Mode),
    RunMission,
    Sidebar,
    Reasoning,
    Theme,
    Motion,
    Export,
    Mcp,
    Sessions,
    Missions,
    Help,
    Stop,
    Quit,
}
impl Command {
    pub const ALL: [Self; 19] = [
        Self::View(Tab::Chat),
        Self::View(Tab::Tasks),
        Self::View(Tab::Changes),
        Self::View(Tab::Usage),
        Self::View(Tab::Settings),
        Self::Mode(Mode::Solo),
        Self::Mode(Mode::Mission),
        Self::RunMission,
        Self::Sidebar,
        Self::Reasoning,
        Self::Theme,
        Self::Motion,
        Self::Export,
        Self::Mcp,
        Self::Sessions,
        Self::Missions,
        Self::Help,
        Self::Stop,
        Self::Quit,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::View(Tab::Chat) => "Chat",
            Self::View(Tab::Tasks) => "Tasks",
            Self::View(Tab::Changes) => "Changes",
            Self::View(Tab::Usage) => "Usage",
            Self::View(Tab::Settings) => "Settings",
            Self::Mode(Mode::Solo) => "Switch to Solo",
            Self::Mode(Mode::Mission) => "Switch to Mission",
            Self::RunMission => "Run mission from draft",
            Self::Sidebar => "Toggle sidebar",
            Self::Reasoning => "Cycle reasoning display",
            Self::Theme => "Toggle theme: slime / terminal / dark",
            Self::Motion => "Cycle motion: full / calm / off",
            Self::Export => "Export run report",
            Self::Mcp => "MCP servers and permissions",
            Self::Sessions => "Recent sessions / Resume",
            Self::Missions => "Resume a persistent Mission",
            Self::Help => "Help",
            Self::Stop => "Stop task",
            Self::Quit => "Quit",
        }
    }
    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Sidebar => "Ctrl+B",
            Self::Reasoning => "Ctrl+R",
            Self::Help => "F1",
            Self::Stop => "Ctrl+S",
            Self::Quit => "Ctrl+Q",
            Self::Export => "/export",
            Self::Mcp => "/mcp",
            Self::Sessions => "/resume",
            Self::Missions => "/missions",
            Self::RunMission => "/run",
            _ => "",
        }
    }
    pub fn unavailable(self, app: &App) -> Option<&'static str> {
        match self {
            Self::RunMission | Self::Missions if app.running || app.resume_pending => {
                Some("stop or finish the current task first")
            }
            Self::RunMission if app.mode != Mode::Mission => Some("switch to Mission first"),
            Self::RunMission if app.input.is_empty() => {
                Some("type the mission objective in the draft first")
            }
            Self::Sessions | Self::Mode(_) if app.resume_pending => Some("session is loading"),
            Self::Sessions if app.running => Some("stop the current task first"),
            Self::Stop if !app.running => Some("no task running"),
            Self::Mode(_) if app.running => Some("stop the current task first"),
            Self::Export if app.run_dir.is_none() => Some("no run journal available"),
            _ => None,
        }
    }
    pub fn matching(query: &str) -> Vec<Self> {
        let query = query.to_lowercase();
        Self::ALL
            .into_iter()
            .filter(|c| c.label().to_lowercase().contains(&query))
            .collect()
    }
}

/// Commands available directly in the composer. Completion and dispatch share the
/// same spellings. Completing /run only fills the draft, never starts workers.
pub const SLASH: &[(&str, Command, &str)] = &[
    ("/resume", Command::Sessions, "Continue a conversation"),
    (
        "/mission",
        Command::Mode(Mode::Mission),
        "Plan a Mission with the coordinator",
    ),
    (
        "/run",
        Command::RunMission,
        "Start workers with an objective",
    ),
    ("/missions", Command::Missions, "Resume a stopped Mission"),
    (
        "/solo",
        Command::Mode(Mode::Solo),
        "Work with a single agent",
    ),
    ("/mcp", Command::Mcp, "Inspect MCP servers and permissions"),
    (
        "/settings",
        Command::View(Tab::Settings),
        "Choose models, limits and theme",
    ),
    (
        "/tasks",
        Command::View(Tab::Tasks),
        "See tasks and required checks",
    ),
    (
        "/changes",
        Command::View(Tab::Changes),
        "Review changes and audit evidence",
    ),
    (
        "/usage",
        Command::View(Tab::Usage),
        "Inspect tokens and cache usage",
    ),
    ("/export", Command::Export, "Save a sanitized run report"),
    ("/help", Command::Help, "Keyboard and mouse shortcuts"),
];

pub fn suggestions(prefix: &str) -> Vec<usize> {
    SLASH
        .iter()
        .enumerate()
        .filter_map(|(i, (name, ..))| name.starts_with(prefix).then_some(i))
        .collect()
}
