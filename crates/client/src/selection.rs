//! Several sidebar threads picked at once, for one action on all of them.
//!
//! Ported from `useThreadSelectionStore` in
//! `upstream/apps/web/src/threadSelectionStore.ts`.

use tern_protocol::ids::ThreadId;

/// The threads picked with Command-click and Shift-click, in the order they
/// were picked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    picked: Vec<ThreadId>,
    /// Where a Shift-click range starts.
    anchor: Option<ThreadId>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.picked.is_empty()
    }

    pub fn len(&self) -> usize {
        self.picked.len()
    }

    pub fn contains(&self, thread: &ThreadId) -> bool {
        self.picked.contains(thread)
    }

    pub fn threads(&self) -> &[ThreadId] {
        &self.picked
    }

    /// Adds `thread`, or takes it out if it was picked. The open thread
    /// looks picked, so a new selection starts from it.
    pub fn toggle(&mut self, thread: &ThreadId, open: Option<&ThreadId>) {
        if self.picked.is_empty()
            && let Some(open) = open.filter(|open| *open != thread)
        {
            self.picked = vec![open.clone(), thread.clone()];
        } else if let Some(index) = self.picked.iter().position(|id| id == thread) {
            self.picked.remove(index);
        } else {
            self.picked.push(thread.clone());
        }
        if self.contains(thread) {
            self.anchor = Some(thread.clone());
        }
    }

    /// Adds every thread of `order`, the rows as the sidebar lists them,
    /// from the anchor to `thread`. With nothing picked, the range starts at
    /// the open thread.
    pub fn extend_to(&mut self, thread: &ThreadId, order: &[ThreadId], open: Option<&ThreadId>) {
        let anchor = if self.picked.is_empty() {
            open
        } else {
            self.anchor.as_ref()
        };
        let range = anchor.and_then(|anchor| {
            let from = order.iter().position(|id| id == anchor)?;
            let to = order.iter().position(|id| id == thread)?;
            Some((anchor.clone(), from.min(to)..=from.max(to)))
        });
        match range {
            Some((anchor, range)) => {
                for id in &order[range] {
                    self.add(id);
                }
                self.anchor = Some(anchor);
            }
            None => {
                self.add(thread);
                self.anchor = Some(thread.clone());
            }
        }
    }

    /// Drops the threads that are no longer listed, such as one deleted.
    pub fn retain(&mut self, listed: impl Fn(&ThreadId) -> bool) {
        self.picked.retain(|id| listed(id));
        if self.anchor.as_ref().is_some_and(|anchor| !listed(anchor)) {
            self.anchor = None;
        }
    }

    pub fn clear(&mut self) {
        self.picked.clear();
        self.anchor = None;
    }

    fn add(&mut self, thread: &ThreadId) {
        if !self.contains(thread) {
            self.picked.push(thread.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(id: &str) -> ThreadId {
        ThreadId(id.into())
    }

    fn ids(ids: &[&str]) -> Vec<ThreadId> {
        ids.iter().map(|value| id(value)).collect()
    }

    #[test]
    fn a_new_selection_starts_from_the_open_thread() {
        let mut selection = Selection::default();
        selection.toggle(&id("b"), Some(&id("a")));
        assert_eq!(selection.threads(), ids(&["a", "b"]));
        // Picking the open thread itself starts with it alone.
        let mut selection = Selection::default();
        selection.toggle(&id("a"), Some(&id("a")));
        assert_eq!(selection.threads(), ids(&["a"]));
    }

    #[test]
    fn a_second_toggle_takes_the_thread_out() {
        let mut selection = Selection::default();
        selection.toggle(&id("a"), None);
        selection.toggle(&id("b"), None);
        selection.toggle(&id("a"), None);
        assert_eq!(selection.threads(), ids(&["b"]));
    }

    #[test]
    fn shift_picks_every_row_between_the_anchor_and_the_click() {
        let order = ids(&["a", "b", "c", "d", "e"]);
        let mut selection = Selection::default();
        selection.toggle(&id("d"), None);
        selection.extend_to(&id("b"), &order, None);
        assert_eq!(selection.threads(), ids(&["d", "b", "c"]));
        // The anchor stays, so a second Shift-click extends from it again.
        selection.extend_to(&id("e"), &order, None);
        assert_eq!(selection.threads(), ids(&["d", "b", "c", "e"]));
    }

    #[test]
    fn shift_with_nothing_picked_ranges_from_the_open_thread() {
        let order = ids(&["a", "b", "c"]);
        let mut selection = Selection::default();
        selection.extend_to(&id("c"), &order, Some(&id("a")));
        assert_eq!(selection.threads(), ids(&["a", "b", "c"]));
    }

    #[test]
    fn shift_without_an_anchor_in_the_list_picks_the_row_alone() {
        let order = ids(&["a", "b", "c"]);
        let mut selection = Selection::default();
        selection.extend_to(&id("b"), &order, None);
        assert_eq!(selection.threads(), ids(&["b"]));
        let mut selection = Selection::default();
        selection.extend_to(&id("b"), &order, Some(&id("gone")));
        assert_eq!(selection.threads(), ids(&["b"]));
    }

    #[test]
    fn threads_that_left_the_list_leave_the_selection() {
        let mut selection = Selection::default();
        selection.toggle(&id("a"), None);
        selection.toggle(&id("b"), None);
        selection.retain(|thread| thread != &id("b"));
        assert_eq!(selection.threads(), ids(&["a"]));
        // The anchor went with it, so Shift-click starts over.
        selection.extend_to(&id("c"), &ids(&["a", "b", "c"]), None);
        assert_eq!(selection.threads(), ids(&["a", "c"]));
    }
}
