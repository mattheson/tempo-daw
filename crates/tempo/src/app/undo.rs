use std::time::{Duration, Instant};

use tempo_core::{AudioAssetId, ClipId, Project};

const MAX_UNDO_HISTORY: usize = 100;

#[derive(Clone)]
pub(super) struct UndoEntry {
    pub project: Project,
    pub selected_clip: Option<ClipId>,
}

#[derive(Default)]
pub(super) struct UndoHistory {
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    /// Timestamp of the last coalesced tempo-scroll edit; consecutive scroll ticks within the
    /// coalesce window skip pushing a new undo entry so the whole gesture undoes in one step.
    last_scroll_at: Option<Instant>,
}

impl UndoHistory {
    /// End any active scroll-coalescing window (called when a non-scroll edit or session starts).
    pub fn break_scroll_coalesce(&mut self) {
        self.last_scroll_at = None;
    }

    /// True if a tempo-scroll tick at `now` falls inside the active coalescing window.
    pub fn is_coalescing_scroll(&self, now: Instant, window: Duration) -> bool {
        self.last_scroll_at
            .is_some_and(|t| now.saturating_duration_since(t) <= window)
    }

    /// Record that a non-NoOp tempo-scroll tick just occurred at `now`.
    pub fn mark_scroll(&mut self, now: Instant) {
        self.last_scroll_at = Some(now);
    }

    pub fn push(&mut self, entry: UndoEntry) {
        self.last_scroll_at = None;
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(entry);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        self.last_scroll_at = None;
        let prev = self.undo_stack.pop()?;
        self.redo_stack.push(capture());
        Some(prev)
    }

    pub fn redo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        self.last_scroll_at = None;
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(capture());
        Some(next)
    }

    pub fn references_asset(&self, asset_id: AudioAssetId) -> bool {
        self.undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .any(|entry| entry.project.references_asset(asset_id))
    }
}
