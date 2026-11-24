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
}

const WIDTH: i32 = 250;
const LIST: &str = "st-sidebar-list";
const FILTER: &str = "st-sidebar-filter";

/// The column, hidden until asked for. `refresh` fills it.
pub fn build(tabs: &adw::TabView) -> gtk::Box {
    let filter = gtk::SearchEntry::builder().placeholder_text("Filter tabs").name(FILTER).visible(false).build();
    let search = gtk::ToggleButton::builder()
        .icon_name("system-search-symbolic")
        .tooltip_text("Filter the tabs")
        .css_classes(["flat"])
        .focus_on_click(false)
        .build();
    let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).css_classes(["sidebar-header"]).build();
    header.append(&gtk::Label::builder().label("Tabs").xalign(0.0).hexpand(true).css_classes(["heading"]).build());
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
        move |filter| apply_filter(&list, &filter.text())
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

/// Show only the rows whose text has every word of the filter.
fn apply_filter(list: &gtk::ListBox, text: &str) {
    let words: Vec<String> = text.to_lowercase().split_whitespace().map(str::to_string).collect();
    let mut index = 0;
    while let Some(row) = list.row_at_index(index) {
        let haystack = row.widget_name().to_lowercase();
        row.set_visible(words.iter().all(|word| haystack.contains(word)));
        index += 1;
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
        list.append(&row);
        if tabs.selected_page().as_ref() == Some(&summary.page) {
            list.select_row(Some(&row));
        }
    }
    if let Some(filter) = find(sidebar.upcast_ref(), FILTER).and_downcast::<gtk::SearchEntry>() {
        apply_filter(&list, &filter.text());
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
    fn places_are_shown_from_the_home_directory() {
        let home = Path::new("/nonexistent-home/u");
        assert_eq!(place(Path::new("/nonexistent-home/u"), Some(home)), "~");
        assert_eq!(place(Path::new("/nonexistent-home/u/src/app"), Some(home)), "~/src/app");
        assert_eq!(place(Path::new("/nonexistent-etc"), Some(home)), "/nonexistent-etc");
    }
}
