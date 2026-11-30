//! The command palette: type to find an action, Enter to run it.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use st_settings::{Action, Settings};

/// What the empty text field says while the commands are listed.
const COMMANDS_HINT: &str = "Type a command, or ? and a task for the agent";

/// Rows shown at once before the list scrolls.
const VISIBLE_ROWS: i32 = 10;

type RunCallback = Box<dyn Fn(Action)>;
type AskCallback = Box<dyn Fn(&str)>;

pub struct CommandPalette {
    /// The floating box; shown and hidden as a whole.
    root: gtk::Box,
    entry: gtk::Entry,
    list: gtk::ListBox,
    /// Every action on offer, with its title and the label of its key.
    entries: RefCell<Vec<(Action, String, String)>>,
    /// What is on offer instead while the box is open as a list of something else (the
    /// suggestions): the same three things for each row. `None` for the commands.
    other: RefCell<Option<Vec<(Action, String, String)>>>,
    /// The actions behind the rows currently listed, in row order.
    listed: RefCell<Vec<Action>>,
    on_run: RefCell<Option<RunCallback>>,
    on_ask: RefCell<Option<AskCallback>>,
    on_close: RefCell<Option<Box<dyn Fn()>>>,
}

/// The task in what was typed, when it starts with a question mark: `?why does this fail`
/// is not a search for a command but something to hand to the agent.
fn task_of(query: &str) -> Option<&str> {
    query.trim_start().strip_prefix('?').map(str::trim)
}

/// Whether every word of `query` occurs in `title`, ignoring case.
#[cfg(test)]
fn matches(title: &str, query: &str) -> bool {
    rank(title, query).is_some()
}

/// How well `title` answers `query`, lower being better; `None` if it does not. A title that
/// is what was typed comes first, then one that starts with it, then one that has it in one
/// piece, then one that only has its words somewhere: so that "close tab" is "Close tab" and
/// not the first action that mentions closing and tabs.
fn rank(title: &str, query: &str) -> Option<u8> {
    let (title, query) = (title.to_lowercase(), query.trim().to_lowercase());
    // A title with a note after a colon is also known by what stands before it.
    let name = title.split(':').next().unwrap_or(&title).trim_end();
    if query.is_empty() {
        Some(3)
    } else if title == query || name == query {
        Some(0)
    } else if title.starts_with(&query) {
        Some(1)
    } else if title.contains(&query) {
        Some(2)
    } else {
        query.split_whitespace().all(|word| title.contains(word)).then_some(3)
    }
}

impl CommandPalette {
    pub fn new(settings: &Settings) -> Rc<Self> {
        let entries = RefCell::new(Self::entries_for(settings));

        let entry = gtk::Entry::builder().placeholder_text(COMMANDS_HINT).build();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).build();
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(VISIBLE_ROWS * 34)
            .child(&list)
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .margin_top(8)
            .width_request(520)
            .visible(false)
            .css_classes(["palette"])
            .build();
        root.append(&entry);
        root.append(&scroller);

        let palette = Rc::new(CommandPalette {
            root,
            entry,
            list,
            entries,
            other: RefCell::new(None),
            listed: RefCell::new(Vec::new()),
            on_run: RefCell::new(None),
            on_ask: RefCell::new(None),
            on_close: RefCell::new(None),
        });

        palette.entry.connect_changed(glib::clone!(
            #[weak]
            palette,
            move |_| palette.refill()
        ));
        palette.entry.connect_activate(glib::clone!(
            #[weak]
            palette,
            move |_| palette.run_selected()
        ));
        palette.list.connect_row_activated(glib::clone!(
            #[weak]
            palette,
            move |_, _| palette.run_selected()
        ));
        // Arrow keys move through the list while the text keeps the focus.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            palette,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| match key {
                gdk::Key::Down => palette.move_selection(1),
                gdk::Key::Up => palette.move_selection(-1),
                gdk::Key::Escape => {
                    palette.close();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        ));
        palette.entry.add_controller(keys);
        palette
    }

    /// What the palette offers under these settings: the actions with their titles and keys.
    fn entries_for(settings: &Settings) -> Vec<(Action, String, String)> {
        let names: Vec<&str> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
        // The texts the user wrote down for typing come after the built-in actions, by their names.
        let typed = (0..settings.key_bindings.snippets().len()).filter_map(|index| u16::try_from(index).ok()).map(Action::SendInput);
        // So do the actions the settings wrote with words of their own.
        let launches = (0..settings.key_bindings.launches().len()).filter_map(|index| u16::try_from(index).ok()).map(Action::Launch);
        Action::palette(settings.profiles.len())
            .into_iter()
            .chain(typed)
            .chain(launches)
            .map(|action| {
                let key = settings.key_bindings.chord_for(&action).map(|c| c.label()).unwrap_or_default();
                let title = match action {
                    Action::SendInput(index) => settings.key_bindings.snippets()[usize::from(index)].name.clone(),
                    Action::Launch(index) => settings.key_bindings.launches()[usize::from(index)].name.clone(),
                    _ => action.title(&names),
                };
                (action, title, key)
            })
            .collect()
    }

    /// Take the profiles and keys of changed settings.
    pub fn reload(&self, settings: &Settings) {
        self.entries.replace(Self::entries_for(settings));
        if self.is_open() {
            self.refill();
        }
    }

    /// The widget to lay over the window's content.
    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// Call `f` with the action the user picked. The palette has closed by then.
    pub fn connect_run(&self, f: impl Fn(Action) + 'static) {
        self.on_run.replace(Some(Box::new(f)));
    }

    /// Call `f` with the task the user typed after a question mark. The palette has closed by then.
    pub fn connect_ask(&self, f: impl Fn(&str) + 'static) {
        self.on_ask.replace(Some(Box::new(f)));
    }

    /// Call `f` when the palette closes, so the focus can go back to the terminal.
    pub fn connect_closed(&self, f: impl Fn() + 'static) {
        self.on_close.replace(Some(Box::new(f)));
    }

    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    pub fn open(&self) {
        self.other.replace(None);
        self.entry.set_placeholder_text(Some(COMMANDS_HINT));
        self.entry.set_text("");
        self.refill();
        self.root.set_visible(true);
        self.entry.grab_focus();
    }

    /// Open the box on a list of its own instead of the commands: rows of an action, a title
    /// and a note at the right, in the order given, narrowed by what is typed as the commands
    /// are. `hint` stands in the empty text field.
    pub fn open_with(&self, rows: Vec<(Action, String, String)>, hint: &str) {
        self.other.replace(Some(rows));
        self.entry.set_placeholder_text(Some(hint));
        self.entry.set_text("");
        self.refill();
        self.root.set_visible(true);
        self.entry.grab_focus();
        // Asked for from the commands, this opens as that list closes, and the keyboard is
        // on its way back to the terminal: it is taken here again once it has got there.
        let entry = self.entry.downgrade();
        let root = self.root.downgrade();
        glib::idle_add_local_once(move || {
            if let (Some(entry), Some(root)) = (entry.upgrade(), root.upgrade())
                && root.is_visible()
            {
                entry.grab_focus();
            }
        });
    }

    /// Move the selection by `step` rows, round the ends of the list.
    pub fn step(&self, step: i32) {
        self.move_selection(step);
    }

    /// Select the row at `index` of what is listed, if there is one.
    pub fn select(&self, index: i32) {
        if let Some(row) = self.list.row_at_index(index) {
            self.list.select_row(Some(&row));
            row.grab_focus();
            self.entry.grab_focus_without_selecting();
        }
    }

    /// Run the selected row, as Enter does.
    pub fn commit(&self) {
        self.run_selected();
    }

    pub fn close(&self) {
        if !self.is_open() {
            return;
        }
        self.root.set_visible(false);
        if let Some(f) = self.on_close.borrow().as_ref() {
            f();
        }
    }

    /// List the actions that match what has been typed, first one selected.
    fn refill(&self) {
        let query = self.entry.text();
        self.list.remove_all();
        let mut listed = Vec::new();
        let other = self.other.borrow();
        // A task for the agent is not looked up among the commands: one row says what Enter does.
        if other.is_none() && task_of(&query).is_some() {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
            row.append(&gtk::Label::builder().label("Hand this task to the agent, in a new tab").xalign(0.0).hexpand(true).build());
            row.append(&gtk::Label::builder().label("Enter").css_classes(["dim-label"]).build());
            self.list.append(&row);
            self.listed.replace(listed);
            self.list.select_row(self.list.row_at_index(0).as_ref());
            return;
        }
        // The best answers first; among equals, the order the actions are listed in.
        let entries = self.entries.borrow();
        let on_offer = other.as_ref().unwrap_or(&entries);
        let mut found: Vec<(u8, &(Action, String, String))> = on_offer.iter().filter_map(|entry| Some((rank(&entry.1, &query)?, entry))).collect();
        found.sort_by_key(|(rank, _)| *rank);
        for (_, (action, title, key)) in found {
            let row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(12).build();
            row.append(&gtk::Label::builder().label(title.as_str()).xalign(0.0).hexpand(true).build());
            row.append(&gtk::Label::builder().label(key.as_str()).css_classes(["dim-label"]).build());
            self.list.append(&row);
            listed.push(*action);
        }
        self.listed.replace(listed);
        self.list.select_row(self.list.row_at_index(0).as_ref());
    }

    fn move_selection(&self, step: i32) -> glib::Propagation {
        let count = self.listed.borrow().len() as i32;
        if count > 0 {
            let current = self.list.selected_row().map_or(0, |row| row.index());
            let next = (current + step).rem_euclid(count);
            if let Some(row) = self.list.row_at_index(next) {
                self.list.select_row(Some(&row));
                // Keep the selected row in view without taking the focus from the text.
                row.grab_focus();
                self.entry.grab_focus_without_selecting();
            }
        }
        glib::Propagation::Stop
    }

    fn run_selected(&self) {
        let query = self.entry.text();
        if let Some(task) = task_of(&query).filter(|_| self.other.borrow().is_none()) {
            self.close();
            if let Some(f) = self.on_ask.borrow().as_ref() {
                f(task);
            }
            return;
        }
        let action = self
            .list
            .selected_row()
            .and_then(|row| self.listed.borrow().get(row.index() as usize).copied());
        self.close();
        if let (Some(action), Some(f)) = (action, self.on_run.borrow().as_ref()) {
            f(action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{matches, rank, task_of};

    #[test]
    fn a_question_mark_starts_a_task_for_the_agent() {
        assert_eq!(task_of("?why does the build fail"), Some("why does the build fail"));
        assert_eq!(task_of("  ? tidy up  "), Some("tidy up"));
        assert_eq!(task_of("?"), Some(""));
        assert_eq!(task_of("new tab?"), None);
    }

    #[test]
    fn what_was_typed_outranks_what_only_has_its_words() {
        let titles = ["Close the other tabs", "Close the tabs to the right", "Close tab", "New tab", "Mark mode: select text with the keyboard", "Focus mode: hide the title bar and the tabs, or show them again"];
        let best = |query: &str| {
            let mut found: Vec<(u8, &str)> = titles.iter().filter_map(|title| Some((rank(title, query)?, *title))).collect();
            found.sort_by_key(|(rank, _)| *rank);
            found.first().map(|(_, title)| *title)
        };
        assert_eq!(best("close tab"), Some("Close tab"));
        assert_eq!(best("Close Tab"), Some("Close tab"));
        assert_eq!(best("close the other"), Some("Close the other tabs"));
        assert_eq!(best("tabs right"), Some("Close the tabs to the right"));
        assert_eq!(best("mark mode"), Some("Mark mode: select text with the keyboard"));
        assert_eq!(best("tab"), Some("Close the other tabs"), "equals stay in the order they are listed in");
        assert_eq!(best("nothing like it"), None);
    }

    #[test]
    fn matching_ignores_case_and_word_order() {
        assert!(matches("Split pane down", ""));
        assert!(matches("Split pane down", "split"));
        assert!(matches("Split pane down", "DOWN spl"));
        assert!(matches("New tab: Zsh", "tab zsh"));
        assert!(!matches("Split pane down", "right"));
        assert!(!matches("New tab", "tabs"));
    }
}
