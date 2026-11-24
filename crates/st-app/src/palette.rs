//! The command palette: type to find an action, Enter to run it.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use st_settings::{Action, Settings};

/// Rows shown at once before the list scrolls.
const VISIBLE_ROWS: i32 = 10;

type RunCallback = Box<dyn Fn(Action)>;

pub struct CommandPalette {
    /// The floating box; shown and hidden as a whole.
    root: gtk::Box,
    entry: gtk::Entry,
    list: gtk::ListBox,
    /// Every action on offer, with its title and the label of its key.
    entries: RefCell<Vec<(Action, String, String)>>,
    /// The actions behind the rows currently listed, in row order.
    listed: RefCell<Vec<Action>>,
    on_run: RefCell<Option<RunCallback>>,
    on_close: RefCell<Option<Box<dyn Fn()>>>,
}

/// Whether every word of `query` occurs in `title`, ignoring case.
fn matches(title: &str, query: &str) -> bool {
    let title = title.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| title.contains(word))
}

impl CommandPalette {
    pub fn new(settings: &Settings) -> Rc<Self> {
        let entries = RefCell::new(Self::entries_for(settings));

        let entry = gtk::Entry::builder().placeholder_text("Type a command").build();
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
            listed: RefCell::new(Vec::new()),
            on_run: RefCell::new(None),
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
        Action::palette(settings.profiles.len())
            .into_iter()
            .map(|action| {
                let key = settings.key_bindings.chord_for(&action).map(|c| c.label()).unwrap_or_default();
                (action, action.title(&names), key)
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

    /// Call `f` when the palette closes, so the focus can go back to the terminal.
    pub fn connect_closed(&self, f: impl Fn() + 'static) {
        self.on_close.replace(Some(Box::new(f)));
    }

    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    pub fn open(&self) {
        self.entry.set_text("");
        self.refill();
        self.root.set_visible(true);
        self.entry.grab_focus();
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
        for (action, title, key) in self.entries.borrow().iter() {
            if !matches(title, &query) {
                continue;
            }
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
    use super::matches;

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
