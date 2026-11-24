//! The pane tree of one tab.
//!
//! A tab's content is an [`adw::Bin`] holding either one terminal or a [`gtk::Paned`] whose two
//! children are again a terminal or a `Paned`. Splitting replaces a terminal with a `Paned`
//! holding it and a new one; closing a pane replaces its `Paned` with the sibling that is left.

use adw::prelude::*;
use gtk::{glib, graphene};

use st_gtk::TerminalView;

/// The place in the tree where a widget sits, so something else can be put there.
enum Slot {
    /// The whole tab.
    Root(adw::Bin),
    Start(gtk::Paned),
    End(gtk::Paned),
}

impl Slot {
    fn of(widget: &impl IsA<gtk::Widget>) -> Option<Self> {
        let widget = widget.upcast_ref::<gtk::Widget>();
        let parent = widget.parent()?;
        if let Some(paned) = parent.downcast_ref::<gtk::Paned>() {
            let is_start = paned.start_child().as_ref() == Some(widget);
            return Some(if is_start { Slot::Start(paned.clone()) } else { Slot::End(paned.clone()) });
        }
        parent.downcast::<adw::Bin>().ok().map(Slot::Root)
    }

    fn set(&self, child: Option<&gtk::Widget>) {
        match self {
            Slot::Root(bin) => bin.set_child(child),
            Slot::Start(paned) => paned.set_start_child(child),
            Slot::End(paned) => paned.set_end_child(child),
        }
    }
}

/// Take the keyboard focus out of the window before the tree under `pane` is rearranged.
/// A `Paned` that loses its focused child while the window's focus points somewhere it cannot
/// account for logs a warning; with no focus at all there is nothing to account for. The caller
/// gives the focus to the right pane afterwards.
///
/// Only when the focus is inside the pane's own tab. The tree of a tab in the background can
/// change (its program ends, say) while the keyboard is in another tab, and that focus is not
/// in the way: taking it would leave the window with none and nobody to give it back.
fn drop_focus(pane: &TerminalView) {
    let (Some(root), Some(tab)) = (pane.root(), root_of(pane)) else { return };
    if root.focus().is_some_and(|focus| focus.is_ancestor(&tab)) {
        root.set_focus(gtk::Widget::NONE);
    }
}

/// Which way a pane is split, named as Windows Terminal names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// The new pane appears to the right.
    Right,
    /// The new pane appears below.
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Put `new` beside `existing`, each taking half of the space `existing` had.
pub fn split(existing: &TerminalView, new: &TerminalView, how: Split) {
    let Some(slot) = Slot::of(existing) else { return };
    drop_focus(existing);
    let (orientation, half) = match how {
        Split::Right => (gtk::Orientation::Horizontal, existing.width() / 2),
        Split::Down => (gtk::Orientation::Vertical, existing.height() / 2),
    };
    let paned = gtk::Paned::builder()
        .orientation(orientation)
        .resize_start_child(true)
        .resize_end_child(true)
        .shrink_start_child(false)
        .shrink_end_child(false)
        .position(half)
        .build();
    slot.set(None);
    paned.set_start_child(Some(existing));
    paned.set_end_child(Some(new));
    slot.set(Some(paned.upcast_ref()));
}

/// What became of the tab after a pane was removed from it.
pub enum Removed {
    /// Other panes remain; this one should get the focus.
    FocusNext(TerminalView),
    /// It was the tab's only pane.
    TabEmpty,
}

/// Take `pane` out of its tab; the sibling it was split with gets its space.
pub fn remove(pane: &TerminalView) -> Removed {
    drop_focus(pane);
    match Slot::of(pane) {
        Some(Slot::Root(bin)) => {
            bin.set_child(gtk::Widget::NONE);
            Removed::TabEmpty
        }
        Some(Slot::Start(paned)) | Some(Slot::End(paned)) => {
            let sibling = [paned.start_child(), paned.end_child()]
                .into_iter()
                .flatten()
                .find(|w| w != pane.upcast_ref::<gtk::Widget>());
            let paned_slot = Slot::of(&paned);
            paned.set_start_child(gtk::Widget::NONE);
            paned.set_end_child(gtk::Widget::NONE);
            if let Some(slot) = paned_slot {
                slot.set(sibling.as_ref());
            }
            match sibling.as_ref().and_then(|w| terminals(w).into_iter().next()) {
                Some(next) => Removed::FocusNext(next),
                None => Removed::TabEmpty,
            }
        }
        None => Removed::TabEmpty,
    }
}

/// Every terminal under `root`, in tree order (left to right, top to bottom).
pub fn terminals(root: &impl IsA<gtk::Widget>) -> Vec<TerminalView> {
    fn walk(widget: &gtk::Widget, found: &mut Vec<TerminalView>) {
        if let Some(view) = widget.downcast_ref::<TerminalView>() {
            found.push(view.clone());
            return;
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            walk(&c, found);
            child = c.next_sibling();
        }
    }
    let mut found = Vec::new();
    walk(root.upcast_ref(), &mut found);
    found
}

/// The tab content that holds `pane`.
pub fn root_of(pane: &TerminalView) -> Option<adw::Bin> {
    pane.ancestor(adw::Bin::static_type()).and_downcast()
}

/// The pane next to `from` in a direction: the nearest one whose area lies on that side and
/// overlaps `from` along the other axis.
pub fn neighbour(from: &TerminalView, direction: Direction) -> Option<TerminalView> {
    let root = root_of(from)?;
    let bounds = |view: &TerminalView| view.compute_bounds(&root);
    let here: graphene::Rect = bounds(from)?;
    let overlaps = |a0: f32, a1: f32, b0: f32, b1: f32| a0 < b1 && b0 < a1;

    terminals(&root)
        .into_iter()
        .filter(|view| view != from)
        .filter_map(|view| {
            let there = bounds(&view)?;
            let (gap, side_by_side) = match direction {
                Direction::Left => (
                    here.x() - (there.x() + there.width()),
                    overlaps(here.y(), here.y() + here.height(), there.y(), there.y() + there.height()),
                ),
                Direction::Right => (
                    there.x() - (here.x() + here.width()),
                    overlaps(here.y(), here.y() + here.height(), there.y(), there.y() + there.height()),
                ),
                Direction::Up => (
                    here.y() - (there.y() + there.height()),
                    overlaps(here.x(), here.x() + here.width(), there.x(), there.x() + there.width()),
                ),
                Direction::Down => (
                    there.y() - (here.y() + here.height()),
                    overlaps(here.x(), here.x() + here.width(), there.x(), there.x() + there.width()),
                ),
            };
            // Panes touch across a separator a few pixels wide, so allow a small negative gap.
            (side_by_side && gap > -1.0).then_some((gap, view))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, view)| view)
}

/// Move the divider next to `pane` by `step` pixels in a direction, growing the pane on that side.
pub fn resize(pane: &TerminalView, direction: Direction, step: i32) {
    let wanted = match direction {
        Direction::Left | Direction::Right => gtk::Orientation::Horizontal,
        Direction::Up | Direction::Down => gtk::Orientation::Vertical,
    };
    // The nearest enclosing split along that axis.
    let mut widget: gtk::Widget = pane.clone().upcast();
    while let Some(parent) = widget.parent() {
        if let Some(paned) = parent.downcast_ref::<gtk::Paned>()
            && paned.orientation() == wanted
        {
            let delta = match direction {
                Direction::Left | Direction::Up => -step,
                Direction::Right | Direction::Down => step,
            };
            paned.set_position((paned.position() + delta).max(0));
            return;
        }
        if parent.is::<adw::Bin>() {
            return;
        }
        widget = parent;
    }
}

/// Give a pane the keyboard focus once GTK has finished rearranging the tree.
pub fn focus_later(pane: &TerminalView) {
    let pane = pane.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(pane) = pane.upgrade() {
            pane.grab_focus();
        }
    });
}
