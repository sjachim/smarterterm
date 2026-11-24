//! The search box: find text in the active pane's screen and history.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use st_gtk::{SearchQuery, SearchStatus, TerminalView};

pub struct SearchBar {
    /// The floating box; shown and hidden as a whole.
    root: gtk::Box,
    entry: gtk::Entry,
    count: gtk::Label,
    case: gtk::ToggleButton,
    regex: gtk::ToggleButton,
    /// The pane being searched while the box is open.
    pane: RefCell<Option<TerminalView>>,
    on_close: RefCell<Option<Box<dyn Fn()>>>,
}

impl SearchBar {
    pub fn new() -> Rc<Self> {
        let entry = gtk::Entry::builder().placeholder_text("Find").width_chars(24).build();
        let count = gtk::Label::builder().width_chars(11).xalign(0.0).css_classes(["dim-label"]).build();
        let toggle = |label: &str, tip: &str| {
            gtk::ToggleButton::builder().label(label).tooltip_text(tip).css_classes(["flat"]).focus_on_click(false).build()
        };
        let case = toggle("Aa", "Match case");
        let regex = toggle(".*", "Regular expression");
        let button = |icon: &str, tip: &str| {
            gtk::Button::builder().icon_name(icon).tooltip_text(tip).css_classes(["flat"]).focus_on_click(false).build()
        };
        let previous = button("go-up-symbolic", "Previous match, towards older output (Enter)");
        let next = button("go-down-symbolic", "Next match (Shift+Enter)");
        let close = button("window-close-symbolic", "Close (Escape)");

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(8)
            .margin_end(16)
            .visible(false)
            .css_classes(["palette", "searchbar"])
            .build();
        for widget in [entry.upcast_ref::<gtk::Widget>(), count.upcast_ref(), case.upcast_ref(), regex.upcast_ref()] {
            root.append(widget);
        }
        for widget in [&previous, &next, &close] {
            root.append(widget);
        }

        let bar = Rc::new(SearchBar {
            root,
            entry,
            count,
            case,
            regex,
            pane: RefCell::new(None),
            on_close: RefCell::new(None),
        });

        bar.entry.connect_changed(glib::clone!(
            #[weak]
            bar,
            move |_| bar.run()
        ));
        for option in [&bar.case, &bar.regex] {
            option.connect_toggled(glib::clone!(
                #[weak]
                bar,
                move |_| bar.run()
            ));
        }
        previous.connect_clicked(glib::clone!(
            #[weak]
            bar,
            move |_| bar.step(false)
        ));
        next.connect_clicked(glib::clone!(
            #[weak]
            bar,
            move |_| bar.step(true)
        ));
        close.connect_clicked(glib::clone!(
            #[weak]
            bar,
            move |_| bar.close()
        ));
        // Enter walks back through the output, newest match first, as in Windows Terminal;
        // Shift+Enter walks forward.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            bar,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| match key {
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    bar.step(state.contains(gdk::ModifierType::SHIFT_MASK));
                    glib::Propagation::Stop
                }
                gdk::Key::Escape => {
                    bar.close();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        ));
        bar.entry.add_controller(keys);
        bar
    }

    /// The widget to lay over the window's content.
    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// Call `f` after the box has closed, to hand the keyboard back.
    pub fn connect_closed(&self, f: impl Fn() + 'static) {
        self.on_close.replace(Some(Box::new(f)));
    }

    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    /// Show the box for `pane` and put the keyboard in it. What was searched for last is still
    /// there, selected, so typing replaces it and Enter repeats it.
    pub fn open(&self, pane: &TerminalView) {
        if let Some(old) = self.pane.replace(Some(pane.clone()))
            && old != *pane
        {
            old.clear_search();
        }
        self.root.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.run();
    }

    /// Hide the box and remove the highlights.
    pub fn close(&self) {
        if !self.is_open() {
            return;
        }
        self.root.set_visible(false);
        if let Some(pane) = self.pane.take() {
            pane.clear_search();
        }
        if let Some(f) = self.on_close.borrow().as_ref() {
            f();
        }
    }

    /// Go to the next match (`forward`: towards newer output) or the previous one.
    pub fn step(&self, forward: bool) {
        let status = self.pane.borrow().as_ref().and_then(|pane| pane.search_step(forward));
        if let Some(status) = status {
            self.show(Ok(status));
        }
    }

    /// Search for what the box holds now.
    fn run(&self) {
        let Some(pane) = self.pane.borrow().clone() else { return };
        let text = self.entry.text();
        if text.is_empty() {
            pane.clear_search();
            self.count.set_label("");
            self.entry.remove_css_class("error");
            return;
        }
        let query = SearchQuery { text: text.into(), case_sensitive: self.case.is_active(), regex: self.regex.is_active() };
        self.show(pane.search(&query));
    }

    fn show(&self, result: Result<SearchStatus, String>) {
        let (label, problem) = match &result {
            Ok(SearchStatus { total: 0, .. }) => ("No results".to_string(), None),
            Ok(status) => {
                let more = if status.capped { "+" } else { "" };
                let at = status.current.map_or(0, |index| index + 1);
                (format!("{at} of {}{more}", status.total), None)
            }
            Err(message) => ("Not valid".to_string(), Some(message.as_str())),
        };
        self.count.set_label(&label);
        self.entry.set_tooltip_text(problem);
        if problem.is_some() { self.entry.add_css_class("error") } else { self.entry.remove_css_class("error") }
    }
}
