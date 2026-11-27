//! Tabs kept running in the background (upstream's per-tab "headless mode"): a tab marked so is
//! taken off the screen when it is closed, its programs still running, and can be put back in a
//! window later from the sidebar's "In the background" list.
//!
//! Where the tab's programs run under session hosts (`keepSessionsRunning`), closing it only lets
//! go of them, and they are listed as background sessions, which outlive smarterterm. Otherwise the
//! tab's widgets are put aside here, inside this process: they live as long as it does, so its last
//! window asks before it closes.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;

thread_local! {
    /// Tabs marked to keep running, by tab id. Not saved: the choice lasts as long as the tab.
    static MARKED: RefCell<HashSet<u32>> = RefCell::new(HashSet::new());
    /// Tabs put aside, oldest first.
    static ASIDE: RefCell<Vec<Kept>> = const { RefCell::new(Vec::new()) };
}

/// A tab put aside: what its page held, with its programs running.
pub struct Kept {
    pub id: u32,
    pub title: String,
    pub cwd: Option<PathBuf>,
    /// The page's content (its pane tree and agent pane), taken out of the window.
    pub content: gtk::Widget,
}

pub fn is_marked(id: u32) -> bool {
    MARKED.with_borrow(|marked| marked.contains(&id))
}

/// Mark or unmark tab `id`; returns whether it is marked now.
pub fn toggle(id: u32) -> bool {
    MARKED.with_borrow_mut(|marked| {
        if !marked.remove(&id) {
            marked.insert(id);
            true
        } else {
            false
        }
    })
}

pub fn unmark(id: u32) {
    MARKED.with_borrow_mut(|marked| marked.remove(&id));
}

pub fn put_aside(kept: Kept) {
    ASIDE.with_borrow_mut(|aside| aside.push(kept));
}

/// Take tab `id` back, to show it again.
pub fn take(id: u32) -> Option<Kept> {
    ASIDE.with_borrow_mut(|aside| aside.iter().position(|kept| kept.id == id).map(|at| aside.remove(at)))
}

pub fn take_all() -> Vec<Kept> {
    ASIDE.with_borrow_mut(std::mem::take)
}

/// The tabs put aside, as (id, title, folder).
pub fn list() -> Vec<(u32, String, Option<PathBuf>)> {
    ASIDE.with_borrow(|aside| aside.iter().map(|kept| (kept.id, kept.title.clone(), kept.cwd.clone())).collect())
}

pub fn count() -> usize {
    ASIDE.with_borrow(Vec::len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_toggled_and_cleared() {
        assert!(!is_marked(7));
        assert!(toggle(7) && is_marked(7));
        assert!(!toggle(7) && !is_marked(7));
        toggle(7);
        unmark(7);
        assert!(!is_marked(7));
    }
}
