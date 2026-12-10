//! Every user-triggerable operation. Keymap, palette and help all use this.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    NextTab,
    PrevTab,
    MoveTabLeft,
    MoveTabRight,
    GotoTab(u8),
    NextWorkspace,
    PrevWorkspace,
    NewTab,
    CloseTab,
    RenameTab,
    RestartTab,
    WorkspaceManager,
    Overview,
    NewWorkspace,
    EditWorkspace,
    CommandPalette,
    MessageBoard,
    SendToTab,
    ChangeAgent,
    BriefAgent,
    NextNeedsInput,
    TogglePassthrough,
    ScrollUp,
    ScrollDown,
    Settings,
    ToggleDnd,
    Help,
    Quit,
    TestNotification,
}

impl Action {
    /// Actions that can be bound to keys, in help/settings display order.
    pub fn bindable() -> Vec<Action> {
        let mut v = vec![
            Action::PrevTab,
            Action::NextTab,
            Action::MoveTabLeft,
            Action::MoveTabRight,
        ];
        v.extend((1..=9).map(Action::GotoTab));
        v.extend([
            Action::PrevWorkspace,
            Action::NextWorkspace,
            Action::NewTab,
            Action::CloseTab,
            Action::RenameTab,
            Action::RestartTab,
            Action::WorkspaceManager,
            Action::Overview,
            Action::NewWorkspace,
            Action::EditWorkspace,
            Action::CommandPalette,
            Action::MessageBoard,
            Action::SendToTab,
            Action::ChangeAgent,
            Action::BriefAgent,
            Action::NextNeedsInput,
            Action::TogglePassthrough,
            Action::ScrollUp,
            Action::ScrollDown,
            Action::Settings,
            Action::ToggleDnd,
            Action::Help,
            Action::Quit,
        ]);
        v
    }

    /// Stable name used in `[keys]` of config.toml.
    pub fn name(self) -> String {
        match self {
            Action::NextTab => "next_tab".into(),
            Action::PrevTab => "prev_tab".into(),
            Action::MoveTabLeft => "move_tab_left".into(),
            Action::MoveTabRight => "move_tab_right".into(),
            Action::GotoTab(n) => format!("goto_tab_{n}"),
            Action::NextWorkspace => "next_workspace".into(),
            Action::PrevWorkspace => "prev_workspace".into(),
            Action::NewTab => "new_tab".into(),
            Action::CloseTab => "close_tab".into(),
            Action::RenameTab => "rename_tab".into(),
            Action::RestartTab => "restart_tab".into(),
            Action::WorkspaceManager => "workspace_manager".into(),
            Action::Overview => "overview".into(),
            Action::NewWorkspace => "new_workspace".into(),
            Action::EditWorkspace => "edit_workspace".into(),
            Action::CommandPalette => "command_palette".into(),
            Action::MessageBoard => "message_board".into(),
            Action::SendToTab => "send_to_tab".into(),
            Action::ChangeAgent => "change_agent".into(),
            Action::BriefAgent => "brief_agent".into(),
            Action::NextNeedsInput => "next_needs_input".into(),
            Action::TogglePassthrough => "toggle_passthrough".into(),
            Action::ScrollUp => "scroll_up".into(),
            Action::ScrollDown => "scroll_down".into(),
            Action::Settings => "settings".into(),
            Action::ToggleDnd => "toggle_dnd".into(),
            Action::Help => "help".into(),
            Action::Quit => "quit".into(),
            Action::TestNotification => "test_notification".into(),
        }
    }

    pub fn description(self) -> String {
        match self {
            Action::NextTab => "Next tab".into(),
            Action::PrevTab => "Previous tab".into(),
            Action::MoveTabLeft => "Move tab left".into(),
            Action::MoveTabRight => "Move tab right".into(),
            Action::GotoTab(n) => format!("Go to tab {n}"),
            Action::NextWorkspace => "Next workspace".into(),
            Action::PrevWorkspace => "Previous workspace".into(),
            Action::NewTab => "New tab".into(),
            Action::CloseTab => "Close tab".into(),
            Action::RenameTab => "Rename tab".into(),
            Action::RestartTab => "Restart tab".into(),
            Action::WorkspaceManager => "Workspace manager".into(),
            Action::Overview => "Overview of all tabs".into(),
            Action::NewWorkspace => "New workspace".into(),
            Action::EditWorkspace => "Edit workspace (name, root folder)".into(),
            Action::CommandPalette => "Command palette".into(),
            Action::MessageBoard => "Message board (messages between tabs, notes)".into(),
            Action::SendToTab => "Send a message to other tabs".into(),
            Action::ChangeAgent => "Change the agent of this tab (restarts it)".into(),
            Action::BriefAgent => "Brief this agent about aiparty (again)".into(),
            Action::NextNeedsInput => "Jump to next tab needing input".into(),
            Action::TogglePassthrough => "Toggle passthrough mode".into(),
            Action::ScrollUp => "Scroll back".into(),
            Action::ScrollDown => "Scroll forward".into(),
            Action::Settings => "Settings".into(),
            Action::ToggleDnd => "Toggle do-not-disturb".into(),
            Action::Help => "Help".into(),
            Action::Quit => "Quit".into(),
            Action::TestNotification => "Send test notification".into(),
        }
    }

    pub fn default_keys(self) -> &'static str {
        match self {
            Action::NextTab => "alt+right",
            Action::PrevTab => "alt+left",
            Action::MoveTabLeft => "alt+shift+left",
            Action::MoveTabRight => "alt+shift+right",
            Action::GotoTab(1) => "alt+1",
            Action::GotoTab(2) => "alt+2",
            Action::GotoTab(3) => "alt+3",
            Action::GotoTab(4) => "alt+4",
            Action::GotoTab(5) => "alt+5",
            Action::GotoTab(6) => "alt+6",
            Action::GotoTab(7) => "alt+7",
            Action::GotoTab(8) => "alt+8",
            Action::GotoTab(9) => "alt+9",
            Action::GotoTab(_) => "",
            Action::NextWorkspace => "alt+down",
            Action::PrevWorkspace => "alt+up",
            Action::NewTab => "alt+t",
            Action::CloseTab => "alt+w",
            Action::RenameTab => "alt+r",
            Action::RestartTab => "",
            Action::WorkspaceManager => "alt+m",
            Action::Overview => "alt+o",
            Action::NewWorkspace => "",
            Action::EditWorkspace => "",
            Action::CommandPalette => "alt+p",
            Action::MessageBoard => "alt+b",
            Action::SendToTab => "alt+x",
            Action::ChangeAgent => "alt+a",
            Action::BriefAgent => "",
            Action::NextNeedsInput => "alt+n",
            Action::TogglePassthrough => "alt+esc alt+i",
            Action::ScrollUp => "alt+pageup",
            Action::ScrollDown => "alt+pagedown",
            Action::Settings => "alt+s alt+,",
            Action::ToggleDnd => "alt+d",
            Action::Help => "alt+? alt+/",
            Action::Quit => "alt+q",
            Action::TestNotification => "",
        }
    }

    pub fn from_name(name: &str) -> Option<Action> {
        Action::bindable().into_iter().find(|a| a.name() == name)
    }
}
