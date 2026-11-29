//! Actions and the keys bound to them.
//!
//! Action ids (`Terminal.OpenNewTab`) and command names (`newTab`) are Windows Terminal's, so a
//! `keybindings` or `actions` section written for it works here for the actions smarterterm has.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

impl Side {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "left" => Some(Side::Left),
            "right" => Some(Side::Right),
            "up" => Some(Side::Up),
            "down" => Some(Side::Down),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
            Side::Up => "up",
            Side::Down => "down",
        }
    }

    fn capitalised(self) -> &'static str {
        match self {
            Side::Left => "Left",
            Side::Right => "Right",
            Side::Up => "Up",
            Side::Down => "Down",
        }
    }
}

/// Something the user can ask the terminal to do, from a key or the command palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Open a tab with the default profile, or the profile at an index of the profile list.
    NewTab(Option<usize>),
    NewWindow,
    /// Open a tab like the current one.
    DuplicateTab,
    NextTab,
    PrevTab,
    /// Select the tab at an index; `usize::MAX` means the last one.
    SwitchToTab(usize),
    ClosePane,
    CloseWindow,
    /// Split the active pane; the new pane appears on that side (right or down).
    SplitPane(Side),
    ResizePane(Side),
    MoveFocus(Side),
    /// Change places with the pane on that side.
    SwapPane(Side),
    /// Select text with the keyboard: arrows move a mark from the cursor, Shift extends the
    /// selection, Enter copies it; or leave that mode.
    ToggleMarkMode,
    /// List what could be typed next (the commands run in the pane before, the user's own
    /// texts) for one to be chosen and typed (Windows Terminal's `showSuggestions`).
    ShowSuggestions,
    /// Take the pane out of its tab and give it a tab of its own, with its program running.
    MovePaneToNewTab,
    /// Move the pane, with its program running, into the tab at this place of the row (counted
    /// from 0), beside the pane that was active there. A place past the last tab is a tab of
    /// its own (Windows Terminal's `movePane` with an `index`).
    MovePaneToTab(usize),
    /// List the other tabs for one to be chosen as the pane's new place.
    MovePaneToAnotherTab,
    /// Turn the split the pane is part of: side by side becomes one above the other, and back.
    ToggleSplitOrientation,
    /// Move the tab one place towards the end of the row (`true`) or towards its start.
    MoveTab(bool),
    /// Close every tab but this one.
    CloseOtherTabs,
    /// Close the tabs after this one.
    CloseTabsAfter,
    ToggleFullscreen,
    CommandPalette,
    /// Show or hide the tab's agent pane.
    OpenAgentPane,
    /// Move the keyboard focus between the agent pane and the terminal.
    FocusAgentPane,
    /// Open the agent pane on the last failed command.
    TriggerAutofix,
    /// Switch the agent pane between the chat and its list of agent sessions.
    ToggleAgentSessions,
    /// Show a tmux session as tabs and panes of this window (tmux control mode).
    AttachTmux,
    /// Show the tmux session on the SSH host of the pane in use as tabs and panes: what runs
    /// there goes on when the connection is lost, and comes back with the next attach.
    AttachTmuxOnHost,
    /// Open a GNU screen session in a new tab (`screen -r`, or `-x` for one attached elsewhere).
    AttachScreen,
    OpenNewTabDropdown,
    OpenSettingsFile,
    /// Open the settings window.
    OpenSettings,
    /// Show the tabs as a list down the left side, with what each is doing, or go back to
    /// the tab strip.
    ToggleSidebar,
    Copy,
    Paste,
    /// Select everything in the pane, history included.
    SelectAll,
    /// Empty the screen and the history; the shell is asked to draw its prompt again.
    ClearBuffer,
    /// Give the tab a name that stays, or with an empty name go back to automatic titles.
    RenameTab,
    /// Choose a colour that marks the tab, or go back to the one its profile gives it.
    TabColor,
    /// Close the tab and everything in it (a tab kept running goes to the background instead).
    CloseTab,
    /// Keep the tab's programs running in the background when the tab or window is closed, or stop
    /// doing so (upstream's per-tab "headless mode").
    ToggleKeepRunning,
    /// Show the quake window, a terminal across the top of the screen, or hide it when it is
    /// in front. No key of ours: the key that calls it from anywhere is the desktop's to give
    /// (to `stctl quake`).
    QuakeMode,
    /// Hide the window's title bar and tab strip, or show them again (Windows Terminal's
    /// "focus mode").
    ToggleFocusMode,
    /// Let the active pane fill its tab, the others out of view, or show them all again.
    TogglePaneZoom,
    /// What is typed in one pane of the tab goes to all of them, or stops doing so.
    ToggleBroadcastInput,
    /// Type a text the user wrote down in the settings (Windows Terminal's `sendInput`): the
    /// one at this place among [`KeyBindings::snippets`].
    SendInput(u16),
    /// Show the shells kept on the SSH host of the pane by smarterterm's own helper, each in
    /// a tab; one is started if there is none.
    AttachSessionsOnHost,
    /// End every tab kept running in the background.
    CloseBackgroundTabs,
    ScrollUp,
    ScrollDown,
    ScrollUpPage,
    ScrollDownPage,
    ScrollToTop,
    ScrollToBottom,
    /// Open the search box for the active pane.
    Find,
    /// Go to the next match towards newer output, or towards older output.
    FindNext,
    FindPrev,
    /// Scroll to the prompt above the view, or the one below (needs shell integration).
    PrevPrompt,
    NextPrompt,
    /// Scroll to the command above (below) the view that failed: our own action.
    PrevFailedCommand,
    NextFailedCommand,
    /// Select what the command above the selection printed (the last command's output when
    /// nothing is selected), or the one below it (needs shell integration).
    SelectPrevOutput,
    SelectNextOutput,
    /// Change the font size by a number of points.
    AdjustFontSize(i32),
    ResetFontSize,
}

impl Action {
    /// Windows Terminal's id for the action.
    pub fn id(&self) -> String {
        match self {
            Action::NewTab(None) => "Terminal.OpenNewTab".into(),
            Action::NewTab(Some(i)) => format!("Terminal.OpenNewTabProfile{i}"),
            Action::NewWindow => "Terminal.OpenNewWindow".into(),
            Action::DuplicateTab => "Terminal.DuplicateTab".into(),
            Action::NextTab => "Terminal.NextTab".into(),
            Action::PrevTab => "Terminal.PrevTab".into(),
            Action::SwitchToTab(usize::MAX) => "Terminal.SwitchToLastTab".into(),
            Action::SwitchToTab(i) => format!("Terminal.SwitchToTab{i}"),
            Action::ClosePane => "Terminal.ClosePane".into(),
            Action::CloseWindow => "Terminal.CloseWindow".into(),
            Action::SplitPane(side) => format!("Terminal.DuplicatePane{}", side.capitalised()),
            Action::ResizePane(side) => format!("Terminal.ResizePane{}", side.capitalised()),
            Action::MoveFocus(side) => format!("Terminal.MoveFocus{}", side.capitalised()),
            Action::SwapPane(side) => format!("Terminal.SwapPane{}", side.capitalised()),
            Action::ToggleSplitOrientation => "Terminal.ToggleSplitOrientation".into(),
            Action::MovePaneToNewTab => "Terminal.MovePaneToNewTab".into(),
            Action::MovePaneToTab(i) => format!("Terminal.MovePaneToTab{i}"),
            Action::MovePaneToAnotherTab => "Terminal.MovePaneToAnotherTab".into(),
            Action::ShowSuggestions => "Terminal.Suggestions".into(),
            Action::ToggleMarkMode => "Terminal.ToggleMarkMode".into(),
            Action::MoveTab(true) => "Terminal.MoveTabForward".into(),
            Action::MoveTab(false) => "Terminal.MoveTabBackward".into(),
            Action::CloseOtherTabs => "Terminal.CloseOtherTabs".into(),
            Action::CloseTabsAfter => "Terminal.CloseTabsAfter".into(),
            Action::ToggleFullscreen => "Terminal.ToggleFullscreen".into(),
            Action::CommandPalette => "Terminal.ToggleCommandPalette".into(),
            Action::OpenAgentPane => "Terminal.OpenAgentPane".into(),
            Action::FocusAgentPane => "Terminal.FocusAgentPane".into(),
            Action::TriggerAutofix => "Terminal.TriggerAutofix".into(),
            Action::ToggleAgentSessions => "Terminal.ToggleAgentSessions".into(),
            Action::AttachTmux => "Terminal.AttachTmux".into(),
            Action::AttachTmuxOnHost => "Terminal.AttachTmuxOnHost".into(),
            Action::AttachScreen => "Terminal.AttachScreen".into(),
            Action::OpenNewTabDropdown => "Terminal.OpenNewTabDropdown".into(),
            Action::OpenSettingsFile => "Terminal.OpenSettingsFile".into(),
            Action::OpenSettings => "Terminal.OpenSettingsUI".into(),
            Action::ToggleSidebar => "Terminal.ToggleSidebar".into(),
            Action::Copy => "Terminal.CopyToClipboard".into(),
            Action::Paste => "Terminal.PasteFromClipboard".into(),
            Action::SelectAll => "Terminal.SelectAll".into(),
            Action::ClearBuffer => "Terminal.ClearBuffer".into(),
            Action::RenameTab => "Terminal.OpenTabRenamer".into(),
            Action::TabColor => "Terminal.OpenTabColorPicker".into(),
            Action::CloseTab => "Terminal.CloseTab".into(),
            Action::ToggleKeepRunning => "Terminal.ToggleKeepRunning".into(),
            Action::QuakeMode => "Terminal.QuakeMode".into(),
            Action::ToggleFocusMode => "Terminal.ToggleFocusMode".into(),
            Action::TogglePaneZoom => "Terminal.TogglePaneZoom".into(),
            Action::ToggleBroadcastInput => "Terminal.ToggleBroadcastInput".into(),
            Action::SendInput(index) => format!("User.SendInput{index}"),
            Action::AttachSessionsOnHost => "Terminal.AttachSessionsOnHost".into(),
            Action::CloseBackgroundTabs => "Terminal.CloseBackgroundTabs".into(),
            Action::ScrollUp => "Terminal.ScrollUp".into(),
            Action::ScrollDown => "Terminal.ScrollDown".into(),
            Action::ScrollUpPage => "Terminal.ScrollUpPage".into(),
            Action::ScrollDownPage => "Terminal.ScrollDownPage".into(),
            Action::ScrollToTop => "Terminal.ScrollToTop".into(),
            Action::ScrollToBottom => "Terminal.ScrollToBottom".into(),
            Action::Find => "Terminal.FindText".into(),
            Action::FindNext => "Terminal.FindNext".into(),
            Action::FindPrev => "Terminal.FindPrev".into(),
            Action::PrevPrompt => "Terminal.ScrollToPreviousMark".into(),
            Action::NextPrompt => "Terminal.ScrollToNextMark".into(),
            Action::PrevFailedCommand => "Terminal.ScrollToPreviousFailedCommand".into(),
            Action::NextFailedCommand => "Terminal.ScrollToNextFailedCommand".into(),
            Action::SelectPrevOutput => "Terminal.SelectOutputPrevious".into(),
            Action::SelectNextOutput => "Terminal.SelectOutputNext".into(),
            Action::AdjustFontSize(d) if *d >= 0 => "Terminal.IncreaseFontSize".into(),
            Action::AdjustFontSize(_) => "Terminal.DecreaseFontSize".into(),
            Action::ResetFontSize => "Terminal.ResetFontSize".into(),
        }
    }

    /// The action with a Windows Terminal id, if smarterterm has it.
    pub fn from_id(id: &str) -> Option<Self> {
        // A text of the user's own, by its place in the settings.
        if let Some(index) = id.strip_prefix("User.SendInput") {
            return index.parse().ok().map(Action::SendInput);
        }
        let rest = id.strip_prefix("Terminal.")?;
        let number = |prefix: &str| rest.strip_prefix(prefix)?.parse::<usize>().ok();
        let side = |prefix: &str| Side::parse(&rest.strip_prefix(prefix)?.to_lowercase());
        Some(match rest {
            "OpenNewTab" => Action::NewTab(None),
            "OpenNewWindow" => Action::NewWindow,
            "DuplicateTab" => Action::DuplicateTab,
            "NextTab" => Action::NextTab,
            "PrevTab" => Action::PrevTab,
            "SwitchToLastTab" => Action::SwitchToTab(usize::MAX),
            "ClosePane" => Action::ClosePane,
            "CloseWindow" => Action::CloseWindow,
            "ToggleFullscreen" => Action::ToggleFullscreen,
            "ToggleCommandPalette" => Action::CommandPalette,
            "OpenAgentPane" => Action::OpenAgentPane,
            "FocusAgentPane" => Action::FocusAgentPane,
            "TriggerAutofix" => Action::TriggerAutofix,
            "ToggleAgentSessions" => Action::ToggleAgentSessions,
            "AttachTmux" => Action::AttachTmux,
            "AttachTmuxOnHost" => Action::AttachTmuxOnHost,
            "AttachScreen" => Action::AttachScreen,
            // Intelligent Terminal's names for the two splits.
            "SplitProfileRight" => Action::SplitPane(Side::Right),
            "SplitProfileDown" => Action::SplitPane(Side::Down),
            "OpenNewTabDropdown" => Action::OpenNewTabDropdown,
            "OpenSettingsFile" => Action::OpenSettingsFile,
            "OpenSettingsUI" => Action::OpenSettings,
            "ToggleSidebar" => Action::ToggleSidebar,
            "CopyToClipboard" => Action::Copy,
            "PasteFromClipboard" => Action::Paste,
            "SelectAll" => Action::SelectAll,
            "ClearBuffer" => Action::ClearBuffer,
            "OpenTabRenamer" => Action::RenameTab,
            "OpenTabColorPicker" => Action::TabColor,
            "CloseTab" => Action::CloseTab,
            "ToggleKeepRunning" => Action::ToggleKeepRunning,
            "QuakeMode" => Action::QuakeMode,
            "ToggleFocusMode" => Action::ToggleFocusMode,
            "ToggleSplitOrientation" => Action::ToggleSplitOrientation,
            "MovePaneToNewTab" => Action::MovePaneToNewTab,
            "MovePaneToAnotherTab" => Action::MovePaneToAnotherTab,
            "Suggestions" => Action::ShowSuggestions,
            "ToggleMarkMode" => Action::ToggleMarkMode,
            "MoveTabForward" => Action::MoveTab(true),
            "MoveTabBackward" => Action::MoveTab(false),
            "CloseOtherTabs" => Action::CloseOtherTabs,
            "CloseTabsAfter" => Action::CloseTabsAfter,
            "TogglePaneZoom" => Action::TogglePaneZoom,
            "ToggleBroadcastInput" => Action::ToggleBroadcastInput,
            "AttachSessionsOnHost" => Action::AttachSessionsOnHost,
            "CloseBackgroundTabs" => Action::CloseBackgroundTabs,
            "ScrollUp" => Action::ScrollUp,
            "ScrollDown" => Action::ScrollDown,
            "ScrollUpPage" => Action::ScrollUpPage,
            "ScrollDownPage" => Action::ScrollDownPage,
            "ScrollToTop" => Action::ScrollToTop,
            "ScrollToBottom" => Action::ScrollToBottom,
            "FindText" => Action::Find,
            "FindNext" => Action::FindNext,
            "FindPrev" => Action::FindPrev,
            "ScrollToPreviousMark" => Action::PrevPrompt,
            "ScrollToNextMark" => Action::NextPrompt,
            "ScrollToPreviousFailedCommand" => Action::PrevFailedCommand,
            "ScrollToNextFailedCommand" => Action::NextFailedCommand,
            "SelectOutputPrevious" => Action::SelectPrevOutput,
            "SelectOutputNext" => Action::SelectNextOutput,
            "IncreaseFontSize" => Action::AdjustFontSize(1),
            "DecreaseFontSize" => Action::AdjustFontSize(-1),
            "ResetFontSize" => Action::ResetFontSize,
            _ => {
                if let Some(i) = number("OpenNewTabProfile") {
                    Action::NewTab(Some(i))
                } else if let Some(i) = number("SwitchToTab") {
                    Action::SwitchToTab(i)
                } else if let Some(i) = number("MovePaneToTab") {
                    Action::MovePaneToTab(i)
                } else if let Some(s) = side("DuplicatePane").filter(|s| matches!(s, Side::Right | Side::Down)) {
                    Action::SplitPane(s)
                } else if let Some(s) = side("ResizePane") {
                    Action::ResizePane(s)
                } else if let Some(s) = side("SwapPane") {
                    Action::SwapPane(s)
                } else {
                    Action::MoveFocus(side("MoveFocus")?)
                }
            }
        })
    }

    /// The action for a `command` value: a name such as `"newTab"`, or an object such as
    /// `{ "action": "splitPane", "split": "down" }`.
    pub fn from_command(command: &Value) -> Option<Self> {
        let name = command.as_str().or_else(|| command.get("action")?.as_str())?;
        let text = |key: &str| command.get(key).and_then(Value::as_str);
        let number = |key: &str| command.get(key).and_then(Value::as_i64);
        Some(match name {
            "newTab" => Action::NewTab(number("index").map(|i| i as usize)),
            "newWindow" => Action::NewWindow,
            "duplicateTab" => Action::DuplicateTab,
            "nextTab" => Action::NextTab,
            "prevTab" => Action::PrevTab,
            "switchToTab" => {
                let index = number("index")?;
                // Windows Terminal writes "the last tab" as the largest 32-bit number.
                Action::SwitchToTab(if index >= u32::MAX as i64 { usize::MAX } else { index as usize })
            }
            "closePane" => Action::ClosePane,
            "closeWindow" => Action::CloseWindow,
            "splitPane" => match text("split") {
                Some("down" | "horizontal") => Action::SplitPane(Side::Down),
                _ => Action::SplitPane(Side::Right),
            },
            "resizePane" => Action::ResizePane(Side::parse(text("direction")?)?),
            "moveFocus" => Action::MoveFocus(Side::parse(text("direction")?)?),
            "swapPane" => Action::SwapPane(Side::parse(text("direction")?)?),
            "toggleSplitOrientation" => Action::ToggleSplitOrientation,
            // Windows Terminal moves a pane to the tab at an index; one past the last is a new
            // tab, and so is no index at all.
            "movePane" => match number("index") {
                Some(index) if index >= 0 => Action::MovePaneToTab(index as usize),
                _ => Action::MovePaneToNewTab,
            },
            "movePaneToNewTab" => Action::MovePaneToNewTab,
            "markMode" => Action::ToggleMarkMode,
            "showSuggestions" => Action::ShowSuggestions,
            "moveTab" => Action::MoveTab(text("direction") != Some("backward")),
            "closeOtherTabs" => Action::CloseOtherTabs,
            "closeTabsAfter" => Action::CloseTabsAfter,
            "toggleFullscreen" => Action::ToggleFullscreen,
            "commandPalette" => Action::CommandPalette,
            "openAgentPane" => Action::OpenAgentPane,
            "focusAgentPane" => Action::FocusAgentPane,
            "triggerAutofix" => Action::TriggerAutofix,
            "toggleAgentSessions" => Action::ToggleAgentSessions,
            "attachTmux" => Action::AttachTmux,
            "attachTmuxOnHost" => Action::AttachTmuxOnHost,
            "attachScreen" => Action::AttachScreen,
            "openNewTabDropdown" => Action::OpenNewTabDropdown,
            "openSettings" if text("target").is_none_or(|t| t == "settingsFile") => Action::OpenSettingsFile,
            "openSettings" if text("target") == Some("settingsUI") => Action::OpenSettings,
            "toggleSidebar" => Action::ToggleSidebar,
            "copy" => Action::Copy,
            "paste" => Action::Paste,
            "selectAll" => Action::SelectAll,
            "clearBuffer" => Action::ClearBuffer,
            "openTabRenamer" | "renameTab" => Action::RenameTab,
            "openTabColorPicker" => Action::TabColor,
            "closeTab" => Action::CloseTab,
            "toggleKeepRunning" => Action::ToggleKeepRunning,
            "quakeMode" => Action::QuakeMode,
            "toggleFocusMode" => Action::ToggleFocusMode,
            "togglePaneZoom" => Action::TogglePaneZoom,
            "toggleBroadcastInput" => Action::ToggleBroadcastInput,
            "attachSessionsOnHost" => Action::AttachSessionsOnHost,
            "closeBackgroundTabs" => Action::CloseBackgroundTabs,
            "scrollUp" => Action::ScrollUp,
            "scrollDown" => Action::ScrollDown,
            "scrollUpPage" => Action::ScrollUpPage,
            "scrollDownPage" => Action::ScrollDownPage,
            "scrollToTop" => Action::ScrollToTop,
            "scrollToBottom" => Action::ScrollToBottom,
            "find" => Action::Find,
            "findMatch" => match text("direction") {
                Some("prev" | "previous") => Action::FindPrev,
                _ => Action::FindNext,
            },
            "scrollToMark" => match text("direction") {
                Some("next") => Action::NextPrompt,
                _ => Action::PrevPrompt,
            },
            "scrollToFailedCommand" => match text("direction") {
                Some("next") => Action::NextFailedCommand,
                _ => Action::PrevFailedCommand,
            },
            "selectOutput" => match text("direction") {
                Some("next") => Action::SelectNextOutput,
                _ => Action::SelectPrevOutput,
            },
            "adjustFontSize" => Action::AdjustFontSize(number("delta")? as i32),
            "resetFontSize" => Action::ResetFontSize,
            _ => return None,
        })
    }

    /// What the command palette calls the action. Profile names come from the caller, which
    /// knows the profile list.
    pub fn title(&self, profile_names: &[&str]) -> String {
        match self {
            Action::NewTab(None) => "New tab".into(),
            Action::NewTab(Some(i)) => match profile_names.get(*i) {
                Some(name) => format!("New tab: {name}"),
                None => format!("New tab: profile {}", i + 1),
            },
            Action::NewWindow => "New window".into(),
            Action::DuplicateTab => "Duplicate tab".into(),
            Action::NextTab => "Next tab".into(),
            Action::PrevTab => "Previous tab".into(),
            Action::SwitchToTab(usize::MAX) => "Go to the last tab".into(),
            Action::SwitchToTab(i) => format!("Go to tab {}", i + 1),
            Action::ClosePane => "Close pane".into(),
            Action::CloseWindow => "Close window".into(),
            Action::SplitPane(side) => format!("Split pane {}", side.word()),
            Action::ResizePane(side) => format!("Resize pane {}", side.word()),
            Action::MoveFocus(side) => format!("Move focus {}", side.word()),
            Action::SwapPane(side) => format!("Swap with the pane {}", match side {
                Side::Left => "to the left",
                Side::Right => "to the right",
                Side::Up => "above",
                Side::Down => "below",
            }),
            Action::ToggleSplitOrientation => "Turn the split: side by side or one above the other".into(),
            Action::MovePaneToNewTab => "Move the pane to a tab of its own".into(),
            Action::MovePaneToTab(i) => format!("Move the pane to tab {}", i + 1),
            Action::MovePaneToAnotherTab => "Move the pane to another tab".into(),
            Action::ShowSuggestions => "Suggestions: commands run here before, and texts to type".into(),
            Action::ToggleMarkMode => "Mark mode: select text with the keyboard".into(),
            Action::MoveTab(true) => "Move the tab to the right".into(),
            Action::MoveTab(false) => "Move the tab to the left".into(),
            Action::CloseOtherTabs => "Close the other tabs".into(),
            Action::CloseTabsAfter => "Close the tabs to the right".into(),
            Action::ToggleFullscreen => "Toggle full screen".into(),
            Action::CommandPalette => "Command palette".into(),
            Action::OpenAgentPane => "Show or hide the agent pane".into(),
            Action::FocusAgentPane => "Switch between the agent pane and the terminal".into(),
            Action::TriggerAutofix => "Ask the agent about the last failed command".into(),
            Action::ToggleAgentSessions => "Show or hide the agent sessions".into(),
            Action::AttachTmux => "Attach to tmux: the session as tabs and panes".into(),
            Action::AttachTmuxOnHost => "Attach to tmux on this host: a session there that outlives the connection".into(),
            Action::AttachScreen => "Attach to screen: a GNU screen session in a new tab".into(),
            Action::OpenNewTabDropdown => "Show the profile menu".into(),
            Action::OpenSettingsFile => "Open the settings file".into(),
            Action::OpenSettings => "Settings".into(),
            Action::ToggleSidebar => "Show or hide the sidebar".into(),
            Action::Copy => "Copy".into(),
            Action::Paste => "Paste".into(),
            Action::SelectAll => "Select all".into(),
            Action::ClearBuffer => "Clear the screen and the history".into(),
            Action::RenameTab => "Rename tab".into(),
            Action::TabColor => "Tab colour: choose one for this tab, or go back to its profile's".into(),
            Action::CloseTab => "Close tab".into(),
            Action::ToggleKeepRunning => "Keep this tab running in the background (or stop keeping it)".into(),
            Action::QuakeMode => "Quake window: show the drop-down terminal, or hide it".into(),
            Action::ToggleFocusMode => "Focus mode: hide the title bar and the tabs, or show them again".into(),
            Action::TogglePaneZoom => "Zoom the pane: let it fill the tab, or show the other panes again".into(),
            Action::ToggleBroadcastInput => "Broadcast input: type into every pane of the tab at once, or stop".into(),
            Action::SendInput(index) => format!("Type text {}", index + 1),
            Action::AttachSessionsOnHost => "Attach to kept sessions on this host: shells there that outlive the connection, without tmux".into(),
            Action::CloseBackgroundTabs => "Close the tabs kept running in the background".into(),
            Action::ScrollUp => "Scroll up a line".into(),
            Action::ScrollDown => "Scroll down a line".into(),
            Action::ScrollUpPage => "Scroll up a page".into(),
            Action::ScrollDownPage => "Scroll down a page".into(),
            Action::ScrollToTop => "Scroll to the top of the history".into(),
            Action::ScrollToBottom => "Scroll to the bottom".into(),
            Action::Find => "Find".into(),
            Action::FindNext => "Find next".into(),
            Action::FindPrev => "Find previous".into(),
            Action::PrevPrompt => "Scroll to the previous prompt".into(),
            Action::NextPrompt => "Scroll to the next prompt".into(),
            Action::PrevFailedCommand => "Scroll to the previous failed command".into(),
            Action::NextFailedCommand => "Scroll to the next failed command".into(),
            Action::SelectPrevOutput => "Select the previous command's output".into(),
            Action::SelectNextOutput => "Select the next command's output".into(),
            Action::AdjustFontSize(d) if *d >= 0 => "Increase font size".into(),
            Action::AdjustFontSize(_) => "Decrease font size".into(),
            Action::ResetFontSize => "Reset font size".into(),
        }
    }

    /// The actions offered in the command palette, for a machine with `profiles` profiles.
    pub fn palette(profiles: usize) -> Vec<Action> {
        let mut actions = vec![Action::NewTab(None)];
        actions.extend((0..profiles).map(|i| Action::NewTab(Some(i))));
        actions.extend([
            Action::NewWindow,
            Action::DuplicateTab,
            Action::NextTab,
            Action::PrevTab,
            Action::ClosePane,
            Action::CloseWindow,
            Action::SplitPane(Side::Right),
            Action::SplitPane(Side::Down),
        ]);
        for side in [Side::Left, Side::Right, Side::Up, Side::Down] {
            actions.push(Action::MoveFocus(side));
        }
        for side in [Side::Left, Side::Right, Side::Up, Side::Down] {
            actions.push(Action::ResizePane(side));
        }
        actions.extend([
            Action::OpenAgentPane,
            Action::FocusAgentPane,
            Action::TriggerAutofix,
            Action::ToggleAgentSessions,
            Action::AttachTmux,
            Action::AttachTmuxOnHost,
            Action::AttachSessionsOnHost,
            Action::AttachScreen,
            Action::ToggleFullscreen,
            Action::ToggleSidebar,
            Action::Copy,
            Action::Paste,
            Action::SelectAll,
            Action::ClearBuffer,
            Action::RenameTab,
            Action::TabColor,
            Action::CloseTab,
            Action::ToggleKeepRunning,
            Action::QuakeMode,
            Action::ToggleFocusMode,
            Action::TogglePaneZoom,
            Action::ToggleBroadcastInput,
            Action::CloseBackgroundTabs,
            Action::ScrollUpPage,
            Action::ScrollDownPage,
            Action::ScrollToTop,
            Action::ScrollToBottom,
            Action::Find,
            Action::FindNext,
            Action::FindPrev,
            Action::PrevPrompt,
            Action::NextPrompt,
            Action::PrevFailedCommand,
            Action::NextFailedCommand,
            Action::SelectPrevOutput,
            Action::SelectNextOutput,
            Action::AdjustFontSize(1),
            Action::AdjustFontSize(-1),
            Action::ResetFontSize,
            Action::OpenSettings,
            Action::OpenSettingsFile,
        ]);
        // The rarer ones last: among actions that answer what was typed equally well, the
        // palette offers the earlier one first, and "close" should not start with the action
        // that closes the most.
        actions.push(Action::ToggleMarkMode);
        actions.push(Action::ShowSuggestions);
        for side in [Side::Left, Side::Right, Side::Up, Side::Down] {
            actions.push(Action::SwapPane(side));
        }
        actions.extend([Action::ToggleSplitOrientation, Action::MovePaneToNewTab, Action::MovePaneToAnotherTab, Action::MoveTab(false), Action::MoveTab(true), Action::CloseOtherTabs, Action::CloseTabsAfter]);
        actions
    }
}

/// A key with modifiers, such as Ctrl+Shift+T.
///
/// `key` names the key itself, not the character Shift turns it into: lower-case, using the
/// names the window system gives (`t`, `1`, `equal`, `minus`, `tab`, `return`, `f11`, `left`,
/// `page_up`, `kp_add`). The app looks keys up by that name, so bindings work on any layout.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: String,
}

impl KeyChord {
    /// Parse Windows Terminal's notation: `ctrl+shift+t`, `alt+shift+plus`, `ctrl+,`, `f11`.
    /// `None` for keys that have no meaning here (the Windows key, scan codes).
    pub fn parse(text: &str) -> Option<Self> {
        let mut chord = KeyChord { ctrl: false, shift: false, alt: false, key: String::new() };
        let lower = text.trim().to_lowercase();
        // "ctrl++" and "ctrl+plus" both mean the plus key: split on '+' but keep a final "+".
        let (modifiers, key) = match lower.strip_suffix("++") {
            Some(modifiers) => (modifiers.to_string(), "+".to_string()),
            None => match lower.rsplit_once('+') {
                Some((modifiers, key)) => (modifiers.to_string(), key.to_string()),
                None => (String::new(), lower.clone()),
            },
        };
        for modifier in modifiers.split('+').filter(|m| !m.is_empty()) {
            match modifier {
                "ctrl" | "control" => chord.ctrl = true,
                "shift" => chord.shift = true,
                "alt" => chord.alt = true,
                _ => return None,
            }
        }
        chord.key = match key.as_str() {
            "" => return None,
            // The key that types "=" and "+" on a US keyboard is "plus" to Windows Terminal.
            "plus" | "+" | "=" => "equal".into(),
            "minus" | "-" => "minus".into(),
            "," | "comma" => "comma".into(),
            "." | "period" => "period".into(),
            // Other punctuation, by the names the window system gives the keys.
            "/" => "slash".into(),
            ";" => "semicolon".into(),
            "'" => "apostrophe".into(),
            "[" => "bracketleft".into(),
            "]" => "bracketright".into(),
            "\\" => "backslash".into(),
            "`" => "grave".into(),
            "enter" => "return".into(),
            "esc" => "escape".into(),
            "pgup" | "pageup" => "page_up".into(),
            "pgdn" | "pagedown" => "page_down".into(),
            "numpad_plus" | "numpad_add" => "kp_add".into(),
            "numpad_minus" | "numpad_subtract" => "kp_subtract".into(),
            "backspace" => "backspace".into(),
            other => match other.strip_prefix("numpad_").or_else(|| other.strip_prefix("numpad")) {
                Some(digit) if digit.len() == 1 => format!("kp_{digit}"),
                _ if other.starts_with("sc(") || other.starts_with("vk(") => return None,
                _ => other.to_string(),
            },
        };
        Some(chord)
    }

    /// The chord as shown next to an action: `Ctrl+Shift+T`.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        let key = match self.key.as_str() {
            "equal" => "Plus".to_string(),
            "minus" => "Minus".to_string(),
            "comma" => ",".to_string(),
            "period" => ".".to_string(),
            "slash" => "/".to_string(),
            "semicolon" => ";".to_string(),
            "apostrophe" => "'".to_string(),
            "bracketleft" => "[".to_string(),
            "bracketright" => "]".to_string(),
            "backslash" => "\\".to_string(),
            "grave" => "`".to_string(),
            "return" => "Enter".to_string(),
            "page_up" => "PageUp".to_string(),
            "page_down" => "PageDown".to_string(),
            "kp_add" => "Numpad+".to_string(),
            "kp_subtract" => "Numpad-".to_string(),
            key if key.len() == 1 => key.to_uppercase(),
            key => {
                let mut chars = key.chars();
                chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
            }
        };
        parts.push(key);
        parts.join("+")
    }

    /// The chord as the settings file writes it, in Windows Terminal's notation:
    /// `ctrl+shift+t`, `alt+shift+plus`, `ctrl+pgup`. [`KeyChord::parse`] reads it back.
    pub fn notation(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        let numpad;
        let key = match self.key.as_str() {
            "equal" => "plus",
            "comma" => ",",
            "period" => ".",
            "slash" => "/",
            "semicolon" => ";",
            "apostrophe" => "'",
            "bracketleft" => "[",
            "bracketright" => "]",
            "backslash" => "\\",
            "grave" => "`",
            "return" => "enter",
            "escape" => "esc",
            "page_up" => "pgup",
            "page_down" => "pgdn",
            "kp_add" => "numpad_plus",
            "kp_subtract" => "numpad_minus",
            key => match key.strip_prefix("kp_") {
                Some(digit) if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
                    numpad = format!("numpad_{digit}");
                    numpad.as_str()
                }
                _ => key,
            },
        };
        parts.push(key);
        parts.join("+")
    }
}

/// Which key does what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBindings(Vec<(KeyChord, Action)>, Vec<Snippet>);

/// A text the user wrote down to have typed (Windows Terminal's `sendInput` action).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    /// What the command palette calls it; without a name of its own, the text itself.
    pub name: String,
    /// What is typed: characters as they are, so a command that is to run ends in `\r`.
    pub input: String,
}

/// Windows Terminal's default bindings, for the actions smarterterm has.
const DEFAULTS: &[(&str, &str)] = &[
    ("alt+f4", "Terminal.CloseWindow"),
    ("alt+enter", "Terminal.ToggleFullscreen"),
    ("f11", "Terminal.ToggleFullscreen"),
    ("ctrl+shift+space", "Terminal.OpenNewTabDropdown"),
    ("ctrl+,", "Terminal.OpenSettingsUI"),
    ("ctrl+shift+,", "Terminal.OpenSettingsFile"),
    ("ctrl+shift+p", "Terminal.ToggleCommandPalette"),
    ("ctrl+shift+m", "Terminal.ToggleMarkMode"),
    ("ctrl+shift+s", "Terminal.ToggleSidebar"),
    ("ctrl+shift+period", "Terminal.OpenAgentPane"),
    ("ctrl+shift+i", "Terminal.FocusAgentPane"),
    ("ctrl+alt+period", "Terminal.TriggerAutofix"),
    ("ctrl+shift+/", "Terminal.ToggleAgentSessions"),
    ("ctrl+shift+t", "Terminal.OpenNewTab"),
    ("ctrl+shift+n", "Terminal.OpenNewWindow"),
    ("ctrl+shift+1", "Terminal.OpenNewTabProfile0"),
    ("ctrl+shift+2", "Terminal.OpenNewTabProfile1"),
    ("ctrl+shift+3", "Terminal.OpenNewTabProfile2"),
    ("ctrl+shift+4", "Terminal.OpenNewTabProfile3"),
    ("ctrl+shift+5", "Terminal.OpenNewTabProfile4"),
    ("ctrl+shift+6", "Terminal.OpenNewTabProfile5"),
    ("ctrl+shift+7", "Terminal.OpenNewTabProfile6"),
    ("ctrl+shift+8", "Terminal.OpenNewTabProfile7"),
    ("ctrl+shift+9", "Terminal.OpenNewTabProfile8"),
    ("ctrl+shift+d", "Terminal.DuplicateTab"),
    ("ctrl+tab", "Terminal.NextTab"),
    ("ctrl+shift+tab", "Terminal.PrevTab"),
    ("ctrl+alt+1", "Terminal.SwitchToTab0"),
    ("ctrl+alt+2", "Terminal.SwitchToTab1"),
    ("ctrl+alt+3", "Terminal.SwitchToTab2"),
    ("ctrl+alt+4", "Terminal.SwitchToTab3"),
    ("ctrl+alt+5", "Terminal.SwitchToTab4"),
    ("ctrl+alt+6", "Terminal.SwitchToTab5"),
    ("ctrl+alt+7", "Terminal.SwitchToTab6"),
    ("ctrl+alt+8", "Terminal.SwitchToTab7"),
    ("ctrl+alt+9", "Terminal.SwitchToLastTab"),
    ("ctrl+shift+w", "Terminal.ClosePane"),
    ("alt+shift+-", "Terminal.DuplicatePaneDown"),
    ("alt+shift+plus", "Terminal.DuplicatePaneRight"),
    ("alt+shift+down", "Terminal.ResizePaneDown"),
    ("alt+shift+left", "Terminal.ResizePaneLeft"),
    ("alt+shift+right", "Terminal.ResizePaneRight"),
    ("alt+shift+up", "Terminal.ResizePaneUp"),
    ("alt+down", "Terminal.MoveFocusDown"),
    ("alt+left", "Terminal.MoveFocusLeft"),
    ("alt+right", "Terminal.MoveFocusRight"),
    ("alt+up", "Terminal.MoveFocusUp"),
    ("ctrl+shift+f", "Terminal.FindText"),
    // Windows Terminal binds no keys to these two; kitty's are used.
    ("ctrl+shift+z", "Terminal.ScrollToPreviousMark"),
    ("ctrl+shift+x", "Terminal.ScrollToNextMark"),
    // Nor to these; the keys are our own choice (O for output, L below it on the keyboard).
    ("ctrl+shift+o", "Terminal.SelectOutputPrevious"),
    ("ctrl+shift+l", "Terminal.SelectOutputNext"),
    ("ctrl+shift+a", "Terminal.SelectAll"),
    ("ctrl+shift+k", "Terminal.ClearBuffer"),
    ("ctrl+shift+c", "Terminal.CopyToClipboard"),
    ("ctrl+insert", "Terminal.CopyToClipboard"),
    ("ctrl+shift+v", "Terminal.PasteFromClipboard"),
    ("shift+insert", "Terminal.PasteFromClipboard"),
    ("ctrl+shift+down", "Terminal.ScrollDown"),
    ("ctrl+shift+pgdn", "Terminal.ScrollDownPage"),
    ("ctrl+shift+up", "Terminal.ScrollUp"),
    ("ctrl+shift+pgup", "Terminal.ScrollUpPage"),
    ("ctrl+shift+home", "Terminal.ScrollToTop"),
    ("ctrl+shift+end", "Terminal.ScrollToBottom"),
    ("ctrl+plus", "Terminal.IncreaseFontSize"),
    ("ctrl+minus", "Terminal.DecreaseFontSize"),
    ("ctrl+numpad_plus", "Terminal.IncreaseFontSize"),
    ("ctrl+numpad_minus", "Terminal.DecreaseFontSize"),
    ("ctrl+0", "Terminal.ResetFontSize"),
    ("ctrl+numpad_0", "Terminal.ResetFontSize"),
    // Not Windows Terminal's, but what Linux terminals use: scrolling by page, and zooming in
    // with the real plus sign (Shift and the "=" key on a US keyboard).
    ("shift+pgup", "Terminal.ScrollUpPage"),
    ("shift+pgdn", "Terminal.ScrollDownPage"),
    ("ctrl+shift+plus", "Terminal.IncreaseFontSize"),
];

impl Default for KeyBindings {
    fn default() -> Self {
        let bindings = DEFAULTS
            .iter()
            .map(|(keys, id)| {
                let chord = KeyChord::parse(keys).expect("default key chords are valid");
                let action = Action::from_id(id).expect("default action ids are known");
                (chord, action)
            })
            .collect();
        KeyBindings(bindings, Vec::new())
    }
}

impl KeyBindings {
    /// Bind a chord, replacing whatever it did; `None` unbinds it.
    pub fn set(&mut self, chord: KeyChord, action: Option<Action>) {
        self.0.retain(|(existing, _)| *existing != chord);
        if let Some(action) = action {
            self.0.push((chord, action));
        }
    }

    pub fn action_for(&self, chord: &KeyChord) -> Option<Action> {
        self.0.iter().find(|(existing, _)| existing == chord).map(|(_, action)| *action)
    }

    /// The first chord bound to an action, to show beside it.
    pub fn chord_for(&self, action: &Action) -> Option<&KeyChord> {
        self.0.iter().find(|(_, bound)| bound == action).map(|(chord, _)| chord)
    }

    /// Every chord bound to an action: the defaults first, then the settings file's own.
    pub fn chords_for(&self, action: &Action) -> Vec<&KeyChord> {
        self.0.iter().filter(|(_, bound)| bound == action).map(|(chord, _)| chord).collect()
    }

    /// The texts the settings have for typing (`sendInput`), in the order they were found:
    /// [`Action::SendInput`] names one by its place here.
    pub fn snippets(&self) -> &[Snippet] {
        &self.1
    }

    /// The place of the text `input` among the snippets, adding it if it is new. `None` when
    /// there are more texts than places.
    fn snippet(&mut self, input: &str, name: Option<&str>) -> Option<u16> {
        // What it is called when it has no name: the text, with what cannot be seen spelled out.
        let shown = || {
            let visible: String = input.chars().map(|c| if c == '\r' || c == '\n' { '⏎' } else if c.is_control() { '·' } else { c }).take(48).collect();
            format!("Type: {visible}")
        };
        let at = match self.1.iter().position(|snippet| snippet.input == input) {
            Some(at) => at,
            None => {
                self.1.push(Snippet { name: name.map_or_else(shown, str::to_string), input: input.to_string() });
                self.1.len() - 1
            }
        };
        // A name given later (the same text bound twice) is taken.
        if let Some(name) = name {
            self.1[at].name = name.to_string();
        }
        u16::try_from(at).ok()
    }

    /// Apply the `keybindings` and `actions` sections of a settings file on top of these.
    /// Returns a warning for each entry that could not be used.
    pub fn apply(&mut self, keybindings: &[Value], actions: &[Value]) -> Vec<String> {
        let mut warnings = Vec::new();
        for entry in keybindings.iter().chain(actions) {
            // A text to type is an action of the user's own making: it is known from here on,
            // for the command palette, whether or not a key is given to it.
            let typed = entry.get("command").filter(|command| command.get("action").and_then(Value::as_str) == Some("sendInput"));
            let typed = match typed {
                Some(command) => match command.get("input").and_then(Value::as_str).filter(|input| !input.is_empty()) {
                    Some(input) => match self.snippet(input, entry.get("name").and_then(Value::as_str)) {
                        Some(index) => Some(Action::SendInput(index)),
                        None => continue,
                    },
                    None => {
                        warnings.push("a \"sendInput\" action needs an \"input\": the text to type".to_string());
                        continue;
                    }
                },
                None => None,
            };
            // `keys` is a string, or a list holding one string. Entries without keys only name
            // an action (for the palette) and bind nothing.
            let keys = match entry.get("keys") {
                Some(Value::String(keys)) => keys.as_str(),
                Some(Value::Array(list)) => match list.first().and_then(Value::as_str) {
                    Some(keys) => keys,
                    None => continue,
                },
                _ => continue,
            };
            let Some(chord) = KeyChord::parse(keys) else {
                warnings.push(format!("the key \"{keys}\" is not one smarterterm can bind"));
                continue;
            };
            let action = match (entry.get("id"), entry.get("command")) {
                _ if typed.is_some() => typed,
                // `"id": null` and `"command": "unbound"` free the key.
                (Some(Value::Null), _) | (_, Some(Value::Null)) => None,
                (_, Some(Value::String(c))) if c == "unbound" => None,
                (Some(Value::String(id)), _) => match Action::from_id(id) {
                    Some(action) => Some(action),
                    // Windows Terminal has many actions smarterterm lacks; say so once per key.
                    None => {
                        warnings.push(format!("\"{keys}\" is bound to \"{id}\", which smarterterm does not have"));
                        continue;
                    }
                },
                (_, Some(command)) => match Action::from_command(command) {
                    Some(action) => Some(action),
                    None => {
                        warnings.push(format!("\"{keys}\" is bound to {command}, which smarterterm does not have"));
                        continue;
                    }
                },
                _ => continue,
            };
            self.set(chord, action);
        }
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chord(text: &str) -> KeyChord {
        KeyChord::parse(text).unwrap()
    }

    #[test]
    fn a_chord_written_out_reads_back_the_same() {
        let mut keys: Vec<&str> = DEFAULTS.iter().map(|(keys, _)| *keys).collect();
        keys.extend(["ctrl+shift+;", "alt+'", "ctrl+[", "ctrl+]", "ctrl+\\", "ctrl+`", "ctrl+esc", "ctrl+numpad_7", "shift+f3", "ctrl+space", "ctrl+kp_multiply"]);
        for keys in keys {
            let chord = chord(keys);
            assert_eq!(KeyChord::parse(&chord.notation()), Some(chord.clone()), "{keys} -> {}", chord.notation());
        }
        assert_eq!(chord("Shift+Ctrl+Plus").notation(), "ctrl+shift+plus");
        assert_eq!(chord("ctrl+shift+pgup").notation(), "ctrl+shift+pgup");
        assert_eq!(chord("ctrl+numpad_0").notation(), "ctrl+numpad_0");
    }

    #[test]
    fn every_action_in_the_palette_has_an_id_that_names_it() {
        for action in Action::palette(9) {
            assert_eq!(Action::from_id(&action.id()), Some(action), "{}", action.id());
        }
    }

    #[test]
    fn parses_windows_terminal_key_notation() {
        assert_eq!(chord("ctrl+shift+t"), KeyChord { ctrl: true, shift: true, alt: false, key: "t".into() });
        assert_eq!(chord("Alt+Shift+Plus").key, "equal");
        assert_eq!(chord("ctrl++").key, "equal");
        assert_eq!(chord("ctrl+plus"), chord("ctrl+="));
        assert_eq!(chord("alt+shift+-").key, "minus");
        assert_eq!(chord("ctrl+,").key, "comma");
        assert_eq!(chord("ctrl+shift+/").key, "slash");
        assert_eq!(chord("ctrl+shift+/").label(), "Ctrl+Shift+/");
        assert_eq!(chord("ctrl+[").key, "bracketleft");
        assert_eq!(chord("f11"), KeyChord { ctrl: false, shift: false, alt: false, key: "f11".into() });
        assert_eq!(chord("ctrl+shift+pgup").key, "page_up");
        assert_eq!(chord("ctrl+numpad_plus").key, "kp_add");
        assert_eq!(chord("ctrl+numpad_0").key, "kp_0");
        assert_eq!(chord("alt+enter").key, "return");
        // Keys with no counterpart here.
        assert_eq!(KeyChord::parse("win+sc(41)"), None);
        assert_eq!(KeyChord::parse("ctrl+"), None);
    }

    #[test]
    fn chords_have_readable_labels() {
        assert_eq!(chord("ctrl+shift+t").label(), "Ctrl+Shift+T");
        assert_eq!(chord("alt+shift+plus").label(), "Alt+Shift+Plus");
        assert_eq!(chord("ctrl+shift+pgup").label(), "Ctrl+Shift+PageUp");
        assert_eq!(chord("f11").label(), "F11");
        assert_eq!(chord("ctrl+tab").label(), "Ctrl+Tab");
    }

    #[test]
    fn ids_round_trip() {
        for action in Action::palette(9).into_iter().chain([
            Action::SwitchToTab(3),
            Action::SwitchToTab(usize::MAX),
            Action::CommandPalette,
            Action::OpenNewTabDropdown,
            Action::ScrollUp,
            Action::ScrollDown,
        ]) {
            assert_eq!(Action::from_id(&action.id()), Some(action), "{}", action.id());
        }
        assert_eq!(Action::from_id("Terminal.QuakeMode"), Some(Action::QuakeMode));
        assert_eq!(Action::from_id("Terminal.DuplicatePaneLeft"), None, "panes split right or down");
    }

    #[test]
    fn defaults_match_windows_terminal() {
        let keys = KeyBindings::default();
        assert_eq!(keys.action_for(&chord("ctrl+shift+t")), Some(Action::NewTab(None)));
        assert_eq!(keys.action_for(&chord("ctrl+shift+3")), Some(Action::NewTab(Some(2))));
        assert_eq!(keys.action_for(&chord("alt+shift+plus")), Some(Action::SplitPane(Side::Right)));
        assert_eq!(keys.action_for(&chord("alt+shift+-")), Some(Action::SplitPane(Side::Down)));
        assert_eq!(keys.action_for(&chord("ctrl+alt+9")), Some(Action::SwitchToTab(usize::MAX)));
        assert_eq!(keys.action_for(&chord("ctrl+=")), Some(Action::AdjustFontSize(1)));
        assert_eq!(keys.action_for(&chord("ctrl+t")), None);
        assert_eq!(keys.chord_for(&Action::ToggleFullscreen).unwrap().label(), "Alt+Enter");
    }

    #[test]
    fn settings_rebind_unbind_and_report() {
        let mut keys = KeyBindings::default();
        let warnings = keys.apply(
            &[
                json!({ "keys": "ctrl+t", "id": "Terminal.OpenNewTab" }),
                json!({ "keys": "ctrl+shift+t", "id": null }),
                json!({ "keys": "ctrl+shift+m", "id": "Terminal.ToggleShaderEffects" }),
                json!({ "keys": "win+sc(41)", "id": "Terminal.OpenNewTab" }),
                json!({ "id": "User.Something", "command": "newTab" }),
            ],
            &[
                json!({ "command": { "action": "splitPane", "split": "down" }, "keys": "ctrl+shift+e" }),
                json!({ "command": { "action": "newTab", "index": 1 }, "keys": ["ctrl+shift+y"] }),
                json!({ "command": "unbound", "keys": "alt+left" }),
            ],
        );
        assert_eq!(keys.action_for(&chord("ctrl+t")), Some(Action::NewTab(None)));
        assert_eq!(keys.action_for(&chord("ctrl+shift+t")), None);
        assert_eq!(keys.action_for(&chord("ctrl+shift+e")), Some(Action::SplitPane(Side::Down)));
        assert_eq!(keys.action_for(&chord("ctrl+shift+y")), Some(Action::NewTab(Some(1))));
        assert_eq!(keys.action_for(&chord("alt+left")), None);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("Terminal.ToggleShaderEffects"));
        assert!(warnings[1].contains("win+sc(41)"));
    }

    #[test]
    fn palette_titles_use_profile_names() {
        assert_eq!(Action::NewTab(Some(1)).title(&["Bash", "Zsh"]), "New tab: Zsh");
        assert_eq!(Action::NewTab(Some(5)).title(&["Bash"]), "New tab: profile 6");
        assert_eq!(Action::SplitPane(Side::Down).title(&[]), "Split pane down");
        assert_eq!(Action::palette(2).len(), Action::palette(0).len() + 2);
    }

    #[test]
    fn search_and_prompt_actions_have_ids_commands_and_keys() {
        for action in [
            Action::Find,
            Action::FindNext,
            Action::FindPrev,
            Action::PrevPrompt,
            Action::NextPrompt,
            Action::SelectPrevOutput,
            Action::SelectNextOutput,
        ] {
            assert_eq!(Action::from_id(&action.id()), Some(action));
        }
        let command = |value: Value| Action::from_command(&value);
        assert_eq!(command(json!("find")), Some(Action::Find));
        assert_eq!(command(json!({ "action": "findMatch", "direction": "prev" })), Some(Action::FindPrev));
        assert_eq!(command(json!({ "action": "findMatch", "direction": "next" })), Some(Action::FindNext));
        assert_eq!(command(json!({ "action": "scrollToMark", "direction": "previous" })), Some(Action::PrevPrompt));
        assert_eq!(command(json!({ "action": "scrollToMark", "direction": "next" })), Some(Action::NextPrompt));
        assert_eq!(command(json!({ "action": "selectOutput", "direction": "prev" })), Some(Action::SelectPrevOutput));
        assert_eq!(command(json!({ "action": "selectOutput", "direction": "next" })), Some(Action::SelectNextOutput));
        let keys = KeyBindings::default();
        assert_eq!(keys.action_for(&KeyChord::parse("ctrl+shift+f").unwrap()), Some(Action::Find));
        assert_eq!(keys.action_for(&KeyChord::parse("ctrl+shift+z").unwrap()), Some(Action::PrevPrompt));
        assert_eq!(keys.action_for(&KeyChord::parse("ctrl+shift+o").unwrap()), Some(Action::SelectPrevOutput));
    }
    #[test]
    fn texts_to_type_are_actions_of_the_users_own() {
        let mut keys = KeyBindings::default();
        let warnings = keys.apply(
            &[],
            &[
                json!({ "command": { "action": "sendInput", "input": "git status\r" }, "keys": "ctrl+alt+g", "name": "Git status" }),
                json!({ "command": { "action": "sendInput", "input": "\u{1b}[A" } }),
                json!({ "command": { "action": "sendInput", "input": "git status\r" }, "keys": "ctrl+alt+s" }),
                json!({ "command": { "action": "sendInput" }, "keys": "ctrl+alt+x" }),
            ],
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        // One text is one snippet, however many keys it has; one without a key is still known.
        let snippets: Vec<(&str, &str)> = keys.snippets().iter().map(|snippet| (snippet.name.as_str(), snippet.input.as_str())).collect();
        assert_eq!(snippets, [("Git status", "git status\r"), ("Type: ·[A", "\u{1b}[A")]);
        assert_eq!(keys.action_for(&chord("ctrl+alt+g")), Some(Action::SendInput(0)));
        assert_eq!(keys.action_for(&chord("ctrl+alt+s")), Some(Action::SendInput(0)));
        assert_eq!(keys.action_for(&chord("ctrl+alt+x")), None);
        assert_eq!(Action::from_id(&Action::SendInput(1).id()), Some(Action::SendInput(1)));
        assert_eq!(Action::from_id(&Action::ToggleBroadcastInput.id()), Some(Action::ToggleBroadcastInput));
        assert_eq!(Action::from_command(&json!("togglePaneZoom")), Some(Action::TogglePaneZoom));
        assert_eq!(Action::from_command(&json!("toggleFocusMode")), Some(Action::ToggleFocusMode));
        for action in [
            Action::SwapPane(Side::Left),
            Action::SwapPane(Side::Down),
            Action::ToggleSplitOrientation,
            Action::MovePaneToNewTab,
            Action::MovePaneToTab(0),
            Action::MovePaneToTab(7),
            Action::MovePaneToAnotherTab,
            Action::ToggleMarkMode,
            Action::ShowSuggestions,
            Action::MoveTab(true),
            Action::MoveTab(false),
            Action::CloseOtherTabs,
            Action::CloseTabsAfter,
        ] {
            assert_eq!(Action::from_id(&action.id()), Some(action), "{}", action.id());
        }
        assert_eq!(Action::from_command(&json!({ "action": "swapPane", "direction": "up" })), Some(Action::SwapPane(Side::Up)));
        assert_eq!(Action::from_command(&json!({ "action": "movePane", "index": 2 })), Some(Action::MovePaneToTab(2)));
        assert_eq!(Action::from_command(&json!({ "action": "movePane" })), Some(Action::MovePaneToNewTab));
        assert_eq!(Action::from_command(&json!("movePaneToNewTab")), Some(Action::MovePaneToNewTab));
        assert_eq!(Action::from_command(&json!({ "action": "moveTab", "direction": "backward" })), Some(Action::MoveTab(false)));
        assert_eq!(Action::from_command(&json!({ "action": "moveTab", "direction": "forward" })), Some(Action::MoveTab(true)));
    }
}
