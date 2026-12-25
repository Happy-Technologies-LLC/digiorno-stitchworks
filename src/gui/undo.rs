//! Bounded undo/redo stack for live SVG stitcher recipe edits.

const DEFAULT_MAX_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub struct UndoStack<T> {
    undo: Vec<T>,
    redo: Vec<T>,
    max_depth: usize,
}

impl<T> Default for UndoStack<T> {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_DEPTH)
    }
}

impl<T> UndoStack<T> {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            max_depth: max_depth.max(1),
        }
    }

    /// Record the state *before* an edit takes place, clearing any redo branch.
    pub fn push(&mut self, previous: T) {
        self.redo.clear();
        if self.undo.len() >= self.max_depth {
            let overflow = self.undo.len() + 1 - self.max_depth;
            self.undo.drain(0..overflow);
        }
        self.undo.push(previous);
    }

    /// Undo: pass the current state (which becomes redoable) and receive the previous state.
    pub fn undo(&mut self, current: T) -> Option<T> {
        let prev = self.undo.pop()?;
        self.redo.push(current);
        Some(prev)
    }

    /// Redo: pass the current state (which becomes undoable) and receive the undone state.
    pub fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_round_trip_and_branch_clear() {
        let mut stack = UndoStack::new(3);
        let mut cur = 0;

        for next in 1..=5 {
            stack.push(cur);
            cur = next;
        }
        assert_eq!(stack.undo_len(), 3);
        assert_eq!(stack.redo_len(), 0);

        cur = stack.undo(cur).unwrap();
        assert_eq!(cur, 4);
        cur = stack.undo(cur).unwrap();
        assert_eq!(cur, 3);
        assert!(stack.can_redo());

        cur = stack.redo(cur).unwrap();
        assert_eq!(cur, 4);

        // New edit wipes redo branch.
        stack.push(cur);
        cur = 99;
        assert!(!stack.can_redo());
        assert_eq!(stack.undo(cur), Some(4));
    }
}
