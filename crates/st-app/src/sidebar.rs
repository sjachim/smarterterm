//! The sidebar: the window's tabs as a list down the left side, each with what it is doing and
//! where. It replaces the tab strip while it shows.

use std::path::{Path, PathBuf};

use adw::prelude::*;
use gtk::glib;

/// How a tab's status line is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Nothing going on.
    Quiet,
    /// Something is running or being worked on.
    Busy,
    /// Something failed or waits for the user.
    Attention,
}

/// What the sidebar shows for one tab.
pub struct TabSummary {
    pub page: adw::TabPage,
    pub title: String,
    pub status: String,
    pub tone: Tone,
    /// The working directory of the tab's active pane.
    pub cwd: Option<PathBuf>,
    /// An agent works in this tab: its agent pane has been opened, or its program is an
    /// agent's own (a task handed over, an agent's profile) or reports its state as one.
    pub agent: bool,
    /// The dot of the tab's colour, if its profile has one.
    pub color: Option<gtk::gio::Icon>,
}

/// A session that runs under a session host with no window showing it (`keepSessionsRunning`):
/// a window closed without its layout being kept, or one that crashed.
pub struct BackgroundSession {
    pub id: String,
    /// What the program called itself, or else its command line.
    pub title: String,
    pub cwd: Option<PathBuf>,
}

/// One of the agent's sessions, as the sidebar lists it under "Recent agent sessions".
pub struct RecentSession {
    /// What the row is known by to whoever opens it: the session's id.
    pub id: String,
    pub title: String,
    /// The agent's name, and how long ago the session was last used.
    pub detail: String,
    pub cwd: Option<PathBuf>,
}

/// How many of the agent's sessions are listed: the most recently used ones.
pub const RECENT_SESSIONS: usize = 8;

const WIDTH: i32 = 250;
const SESSIONS: &str = "st-sidebar-sessions";
const SESSIONS_SECTION: &str = "st-sidebar-sessions-section";
const LIST: &str = "st-sidebar-list";
const FILTER: &str = "st-sidebar-filter";
const AGENTS_ONLY: &str = "st-sidebar-agents-only";
/// The class of a row whose tab an agent works in.
const HAS_AGENT: &str = "has-agent";
const BACKGROUND: &str = "st-sidebar-background";
const BACKGROUND_HEADING: &str = "st-sidebar-background-heading";

/// The column, hidden until asked for. `refresh` fills it; `refresh_background` its list of
/// background sessions, where choosing one calls `open` with its id.
/// `open_session` is called with the id of an agent's session chosen under "Recent agent
/// sessions".
pub fn build(tabs: &adw::TabView, open: impl Fn(String) + 'static, open_session: impl Fn(String) + 'static) -> gtk::Box {
    let filter = gtk::SearchEntry::builder().placeholder_text("Filter tabs").name(FILTER).visible(false).build();
    let search = gtk::ToggleButton::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text("Filter the tabs")
        .css_classes(["flat"])
        .focus_on_click(false)
        .build();
    let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).css_classes(["sidebar-header"]).build();
    header.append(&gtk::Label::builder().label("Tabs").xalign(0.0).hexpand(true).css_classes(["heading"]).build());
    // As upstream's "Agents only": the tabs an agent works in, the others out of the way.
    let agents_only = gtk::ToggleButton::builder()
        .label("Agents")
        .tooltip_text("Show only the tabs an agent works in")
        .css_classes(["flat", "sidebar-agents-only"])
        .focus_on_click(false)
        .name(AGENTS_ONLY)
        .build();
    header.append(&agents_only);
    header.append(&search);

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .activate_on_single_click(true)
        // Clicking a tab must leave the keyboard in the terminal.
        .can_focus(false)
        .name(LIST)
        .css_classes(["navigation-sidebar"])
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();

    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .width_request(WIDTH)
        .visible(false)
        .css_classes(["st-sidebar"])
        .build();
    root.append(&header);
    root.append(&filter);
    root.append(&scroller);

    let background_heading = gtk::Label::builder()
        .label("In the background")
        .xalign(0.0)
        .tooltip_text("Programs still running that no window shows; choose one to open it in a new tab")
        .name(BACKGROUND_HEADING)
        .visible(false)
        .css_classes(["heading", "sidebar-header"])
        .build();
    let background = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .activate_on_single_click(true)
        .can_focus(false)
        .name(BACKGROUND)
        .visible(false)
        .css_classes(["navigation-sidebar"])
        .build();
    background.connect_row_activated(move |_, row| open(row.widget_name().to_string()));

    // As upstream's sidebar: the agent's sessions, newest first, in a section that folds away.
    let sessions = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .activate_on_single_click(true)
        .can_focus(false)
        .name(SESSIONS)
        .css_classes(["navigation-sidebar"])
        .build();
    sessions.connect_row_activated(move |_, row| open_session(row.widget_name().to_string()));
    let sessions_section = gtk::Expander::builder()
        .label("Recent agent sessions")
        .tooltip_text("The agent's conversations, the last used first; choose one to go to it or open it again")
        .expanded(true)
        .child(&sessions)
        .name(SESSIONS_SECTION)
        .visible(false)
        .css_classes(["sidebar-header", "sidebar-sessions"])
        .build();
    root.append(&sessions_section);
    // Last, at the bottom edge: what runs with no window showing it.
    root.append(&background_heading);
    root.append(&background);

    search.connect_toggled(glib::clone!(
        #[weak]
        filter,
        move |button| {
            filter.set_visible(button.is_active());
            if button.is_active() {
                filter.grab_focus();
            } else {
                filter.set_text("");
            }
        }
    ));
    // Rows are in tab order, so a row's index is its tab's position.
    filter.connect_search_changed(glib::clone!(
        #[weak]
        list,
        #[weak]
        agents_only,
        move |filter| apply_filter(&list, &filter.text(), agents_only.is_active())
    ));
    agents_only.connect_toggled(glib::clone!(
        #[weak]
        list,
        #[weak]
        filter,
        move |button| apply_filter(&list, &filter.text(), button.is_active())
    ));
    list.connect_row_activated(glib::clone!(
        #[weak]
        tabs,
        move |_, row| {
            if row.index() >= 0 && row.index() < tabs.n_pages() {
                tabs.set_selected_page(&tabs.nth_page(row.index()));
            }
        }
    ));
    root
}

/// Show only the rows whose text has every word of the filter and, with `agents_only`, whose
/// tab an agent works in.
fn apply_filter(list: &gtk::ListBox, text: &str, agents_only: bool) {
    let words: Vec<String> = text.to_lowercase().split_whitespace().map(str::to_string).collect();
    let mut index = 0;
    while let Some(row) = list.row_at_index(index) {
        let haystack = row.widget_name().to_lowercase();
        row.set_visible(words.iter().all(|word| haystack.contains(word)) && (!agents_only || row.has_css_class(HAS_AGENT)));
        index += 1;
    }
}

/// Whether the sidebar shows only the tabs an agent works in, and how many rows it shows:
/// for whoever asks through the control socket.
pub fn shown(sidebar: &gtk::Box) -> (bool, usize) {
    let agents_only = find(sidebar.upcast_ref(), AGENTS_ONLY).and_downcast::<gtk::ToggleButton>().is_some_and(|button| button.is_active());
    let mut rows = 0;
    if let Some(list) = find(sidebar.upcast_ref(), LIST).and_downcast::<gtk::ListBox>() {
        let mut index = 0;
        while let Some(row) = list.row_at_index(index) {
            rows += usize::from(row.is_visible());
            index += 1;
        }
    }
    (agents_only, rows)
}

/// Turn "Agents only" on or off.
pub fn set_agents_only(sidebar: &gtk::Box, on: bool) {
    if let Some(button) = find(sidebar.upcast_ref(), AGENTS_ONLY).and_downcast::<gtk::ToggleButton>() {
        button.set_active(on);
    }
}

/// Rebuild the list from the tabs as they are now. Cheap enough to do on every change: a
/// window has a handful of tabs. Does nothing while the sidebar is hidden.
pub fn refresh(sidebar: &gtk::Box, tabs: &adw::TabView, summaries: Vec<TabSummary>) {
    if !sidebar.is_visible() {
        return;
    }
    let Some(list) = find(sidebar.upcast_ref(), LIST).and_downcast::<gtk::ListBox>() else { return };
    list.remove_all();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for summary in summaries {
        let title = gtk::Label::builder()
            .label(&summary.title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["sidebar-title"])
            .build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close tab")
            .css_classes(["flat", "circular", "sidebar-close"])
            .valign(gtk::Align::Center)
            .focus_on_click(false)
            .build();
        close.connect_clicked(glib::clone!(
            #[weak]
            tabs,
            #[weak(rename_to = page)]
            summary.page,
            move |_| tabs.close_page(&page)
        ));
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        if let Some(color) = &summary.color {
            top.append(&gtk::Image::builder().gicon(color).pixel_size(12).valign(gtk::Align::Center).build());
        }
        top.append(&title);
        top.append(&close);

        let status = gtk::Label::builder()
            .label(&summary.status)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["sidebar-status"])
            .build();
        status.add_css_class(match summary.tone {
            Tone::Quiet => "quiet",
            Tone::Busy => "busy",
            Tone::Attention => "attention",
        });
        let place = summary.cwd.as_deref().map(|cwd| place(cwd, home.as_deref())).unwrap_or_default();
        let place_label = gtk::Label::builder()
            .label(&place)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .css_classes(["sidebar-place", "dim-label"])
            .build();

        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).build();
        content.append(&top);
        content.append(&status);
        if !place.is_empty() {
            content.append(&place_label);
        }
        // The row's name carries its text, for the filter.
        let row = gtk::ListBoxRow::builder()
            .child(&content)
            .name(format!("{} {} {}", summary.title, summary.status, place))
            .build();
        if summary.agent {
            row.add_css_class(HAS_AGENT);
        }
        list.append(&row);
        if tabs.selected_page().as_ref() == Some(&summary.page) {
            list.select_row(Some(&row));
        }
    }
    if let Some(filter) = find(sidebar.upcast_ref(), FILTER).and_downcast::<gtk::SearchEntry>() {
        let agents_only = find(sidebar.upcast_ref(), AGENTS_ONLY).and_downcast::<gtk::ToggleButton>().is_some_and(|button| button.is_active());
        apply_filter(&list, &filter.text(), agents_only);
    }
}

/// Show these background sessions under the tabs; the section is hidden when there are none.
pub fn refresh_background(sidebar: &gtk::Box, sessions: Vec<BackgroundSession>) {
    let (Some(list), Some(heading)) = (
        find(sidebar.upcast_ref(), BACKGROUND).and_downcast::<gtk::ListBox>(),
        find(sidebar.upcast_ref(), BACKGROUND_HEADING),
    ) else {
        return;
    };
    list.remove_all();
    heading.set_visible(!sessions.is_empty());
    list.set_visible(!sessions.is_empty());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for session in sessions {
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).build();
        content.append(
            &gtk::Label::builder()
                .label(&session.title)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["sidebar-title"])
                .build(),
        );
        if let Some(cwd) = session.cwd.as_deref() {
            content.append(
                &gtk::Label::builder()
                    .label(place(cwd, home.as_deref()))
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::Start)
                    .css_classes(["sidebar-place", "dim-label"])
                    .build(),
            );
        }
        // The row's name is the session's id, for opening it.
        list.append(&gtk::ListBoxRow::builder().child(&content).name(&session.id).tooltip_text("Open in a new tab").build());
    }
}

/// Show these sessions of the agent's under the tabs; the section is hidden when there are
/// none. The list is left alone when nothing in it changed, so a row being pointed at does
/// not flicker.
pub fn refresh_sessions(sidebar: &gtk::Box, sessions: Vec<RecentSession>) {
    let (Some(list), Some(section)) =
        (find(sidebar.upcast_ref(), SESSIONS).and_downcast::<gtk::ListBox>(), find(sidebar.upcast_ref(), SESSIONS_SECTION))
    else {
        return;
    };
    section.set_visible(!sessions.is_empty());
    let signature = |title: &str, detail: &str| format!("{title}\n{detail}");
    let mut shown = Vec::new();
    let mut index = 0;
    while let Some(row) = list.row_at_index(index) {
        shown.push((row.widget_name().to_string(), row.tooltip_text().map(|text| text.to_string()).unwrap_or_default()));
        index += 1;
    }
    let wanted: Vec<(String, String)> = sessions.iter().map(|session| (session.id.clone(), signature(&session.title, &session.detail))).collect();
    if shown == wanted {
        return;
    }
    list.remove_all();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for session in sessions {
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(1).build();
        content.append(
            &gtk::Label::builder().label(&session.title).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["sidebar-title"]).build(),
        );
        content.append(
            &gtk::Label::builder().label(&session.detail).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["sidebar-status", "quiet"]).build(),
        );
        if let Some(cwd) = session.cwd.as_deref() {
            content.append(
                &gtk::Label::builder()
                    .label(place(cwd, home.as_deref()))
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::Start)
                    .css_classes(["sidebar-place", "dim-label"])
                    .build(),
            );
        }
        // The row's name is the session's id, for opening it; its tooltip says all of it.
        list.append(&gtk::ListBoxRow::builder().child(&content).name(&session.id).tooltip_text(signature(&session.title, &session.detail)).build());
    }
}

/// The ids of the agent's sessions the sidebar lists, in order.
pub fn sessions_listed(sidebar: &gtk::Box) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(list) = find(sidebar.upcast_ref(), SESSIONS).and_downcast::<gtk::ListBox>() {
        let mut index = 0;
        while let Some(row) = list.row_at_index(index) {
            ids.push(row.widget_name().to_string());
            index += 1;
        }
    }
    ids
}

/// How long ago `then` was, seen from `now` (both in milliseconds since 1970), in a few words.
pub fn ago(then: u64, now: u64) -> String {
    let minutes = now.saturating_sub(then) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        1440..=2879 => "yesterday".into(),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// A directory as the sidebar shows it: the home directory as `~`, and the git branch after it
/// if it is in a repository.
fn place(cwd: &Path, home: Option<&Path>) -> String {
    let shown = match home.and_then(|home| cwd.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => cwd.display().to_string(),
    };
    match git_branch(cwd) {
        Some(branch) => format!("{shown}  \u{2387} {branch}"),
        None => shown,
    }
}

/// The branch checked out in the repository `dir` is in, read from its files (no `git` is
/// run): the branch name, or the start of the commit id when no branch is checked out.
pub fn git_branch(dir: &Path) -> Option<String> {
    let dot_git = dir.ancestors().map(|dir| dir.join(".git")).find(|path| path.exists())?;
    // In a linked worktree or a submodule `.git` is a file naming the real directory.
    let git_dir = if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        if target.is_absolute() { target } else { dot_git.parent()?.join(target) }
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => Some(branch.to_string()),
        None => (head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit())).then(|| head[..7].to_string()),
    }
}

/// The first widget under `root` with this widget name.
fn find(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if root.widget_name() == name {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find(&c, name) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("st-sidebar-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_branch_is_read_from_the_repository_a_directory_is_in() {
        let repo = scratch("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        assert_eq!(git_branch(&repo.join("src/deep")).as_deref(), Some("feature/x"));

        // No branch checked out: the start of the commit id.
        std::fs::write(repo.join(".git/HEAD"), "0123456789abcdef0123456789abcdef01234567\n").unwrap();
        assert_eq!(git_branch(&repo).as_deref(), Some("0123456"));

        // A linked worktree: `.git` is a file that names the real directory.
        let worktree = scratch("worktree");
        std::fs::create_dir_all(repo.join(".git/worktrees/w")).unwrap();
        std::fs::write(repo.join(".git/worktrees/w/HEAD"), "ref: refs/heads/side\n").unwrap();
        std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", repo.join(".git/worktrees/w").display())).unwrap();
        assert_eq!(git_branch(&worktree).as_deref(), Some("side"));

        let plain = scratch("plain");
        // The scratch directory may itself sit inside a repository; only check when it does not.
        if plain.ancestors().all(|dir| !dir.join(".git").exists()) {
            assert_eq!(git_branch(&plain), None);
        }
        for dir in [repo, worktree, plain] {
            std::fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn how_long_ago_is_said_in_a_few_words() {
        let minute = 60_000;
        let now = 10_000 * minute;
        for (before, said) in [(0, "just now"), (1, "1 min ago"), (59, "59 min ago"), (60, "1 h ago"), (1439, "23 h ago"), (1440, "yesterday"), (2880, "2 days ago"), (7200, "5 days ago")] {
            assert_eq!(ago(now - before * minute, now), said);
        }
        // A clock that went back does not make a session come from the future.
        assert_eq!(ago(now + minute, now), "just now");
    }

    #[test]
    fn places_are_shown_from_the_home_directory() {
        let home = Path::new("/nonexistent-home/u");
        assert_eq!(place(Path::new("/nonexistent-home/u"), Some(home)), "~");
        assert_eq!(place(Path::new("/nonexistent-home/u/src/app"), Some(home)), "~/src/app");
        assert_eq!(place(Path::new("/nonexistent-etc"), Some(home)), "/nonexistent-etc");
    }
}
