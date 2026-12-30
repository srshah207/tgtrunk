//! GOAL: Shared reverse-paint-order hitbox list reused by every TUI screen and modal sheet.
//! FLOW: Render pushes non-empty `(Rect, T)` entries -> mouse handlers query `hit_test(col, row)`.
//! INVARIANT: Last-pushed entry wins on overlap; zero-width/zero-height rects are ignored on push.

use ratatui::layout::{Position, Rect};

/// Per-frame hitbox list queried in reverse paint order so topmost widgets win.
#[derive(Debug, Clone)]
pub struct HitList<T> {
    entries: Vec<(Rect, T)>,
}

impl<T> Default for HitList<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<T> HitList<T> {
    /// Removes all entries from the previous frame.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Records a non-empty hit rectangle for `target`.
    pub fn push(&mut self, rect: Rect, target: T) {
        if rect.width > 0 && rect.height > 0 {
            self.entries.push((rect, target));
        }
    }

    /// Returns the topmost target containing `(col, row)`.
    pub fn hit_test(&self, col: u16, row: u16) -> Option<&T> {
        let pos = Position::new(col, row);
        self.entries
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(pos))
            .map(|(_, target)| target)
    }

    /// Returns the topmost copied target containing `(col, row)`.
    pub fn hit_test_copy(&self, col: u16, row: u16) -> Option<T>
    where
        T: Copy,
    {
        self.hit_test(col, row).copied()
    }

    /// Returns the topmost rectangle registered for `target`.
    pub fn rect_of(&self, target: &T) -> Option<Rect>
    where
        T: PartialEq,
    {
        self.entries
            .iter()
            .rev()
            .find(|(_, entry)| entry == target)
            .map(|(rect, _)| *rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topmost_entry_wins_and_zero_area_rects_are_ignored() {
        let mut hits = HitList::default();
        hits.push(Rect::new(0, 0, 10, 10), "base");
        hits.push(Rect::new(2, 2, 4, 4), "overlay");
        hits.push(Rect::new(2, 2, 0, 4), "empty-w");
        hits.push(Rect::new(2, 2, 4, 0), "empty-h");

        assert_eq!(hits.hit_test(3, 3), Some(&"overlay"));
        assert_eq!(hits.hit_test_copy(1, 1), Some("base"));
        assert_eq!(hits.hit_test(12, 12), None);
        assert_eq!(hits.rect_of(&"empty-w"), None);
        assert_eq!(hits.rect_of(&"overlay"), Some(Rect::new(2, 2, 4, 4)));

        hits.clear();
        assert_eq!(hits.hit_test(3, 3), None);
    }
}
