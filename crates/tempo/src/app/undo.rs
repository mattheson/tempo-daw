use std::time::{Duration, Instant};

use tempo_model::{AudioAssetId, ClipId, Project};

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

    fn entries_mut(&mut self) -> impl Iterator<Item = &mut UndoEntry> {
        self.undo_stack.iter_mut().chain(self.redo_stack.iter_mut())
    }

    /// Update placeholder clip length across stored snapshots when a headerless audio file's
    /// true duration becomes known on decode completion.
    pub fn expand_clips_to_free_space(
        &mut self,
        asset_id: AudioAssetId,
        total_frames: u64,
        sample_rate: u32,
    ) {
        for entry in self.entries_mut() {
            entry
                .project
                .expand_clips_to_free_space(asset_id, total_frames, sample_rate);
        }
    }

    /// Remove placeholder clips for an asset whose background decode failed after header probe.
    pub fn remove_clips_for_asset(&mut self, asset_id: AudioAssetId) {
        for entry in self.entries_mut() {
            if entry.project.remove_clips_for_asset(asset_id)
                && entry
                    .selected_clip
                    .is_some_and(|cid| entry.project.clip(cid).is_none())
            {
                entry.selected_clip = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(bpm: f64, selected_clip: Option<ClipId>) -> UndoEntry {
        UndoEntry {
            project: Project::empty(bpm),
            selected_clip,
        }
    }

    #[test]
    fn single_undo_redo_restores_snapshots() {
        let mut history = UndoHistory::default();
        history.push(entry(120.0, None));

        let restored = history
            .undo(|| entry(140.0, Some(ClipId(7))))
            .expect("undo entry");
        assert_eq!(restored.project.tempo.bpm, 120.0);
        assert_eq!(restored.selected_clip, None);
        assert!(history.undo_stack.is_empty());
        assert_eq!(history.redo_stack.len(), 1);

        let redone = history
            .redo(|| entry(120.0, None))
            .expect("redo entry");
        assert_eq!(redone.project.tempo.bpm, 140.0);
        assert_eq!(redone.selected_clip, Some(ClipId(7)));
        assert_eq!(history.undo_stack.len(), 1);
        assert!(history.redo_stack.is_empty());
    }

    #[test]
    fn scroll_coalesce_window_tracks_quiet_gaps_and_breaks_on_unrelated_edits() {
        let mut history = UndoHistory::default();
        let t0 = Instant::now();
        let window = Duration::from_millis(600);

        assert!(!history.is_coalescing_scroll(t0, window));
        history.push(entry(120.0, None));
        history.mark_scroll(t0);
        assert!(history.is_coalescing_scroll(t0 + Duration::from_millis(100), window));
        assert!(!history.is_coalescing_scroll(t0 + Duration::from_secs(1), window));

        // Any unrelated push or break immediately closes the coalescing window.
        history.push(entry(125.0, None));
        assert!(!history.is_coalescing_scroll(t0 + Duration::from_millis(150), window));
    }

    #[test]
    fn new_edit_clears_redo_stack() {
        let mut history = UndoHistory::default();
        history.push(entry(120.0, None));
        assert!(history.undo(|| entry(130.0, None)).is_some());
        assert_eq!(history.redo_stack.len(), 1);

        history.push(entry(140.0, None));
        assert!(history.redo_stack.is_empty());
    }

    #[test]
    fn undo_history_is_capped() {
        let mut history = UndoHistory::default();
        for i in 0..(MAX_UNDO_HISTORY + 25) {
            history.push(entry(60.0 + i as f64, None));
        }
        assert_eq!(history.undo_stack.len(), MAX_UNDO_HISTORY);
        assert_eq!(history.undo_stack[0].project.tempo.bpm, 85.0);
    }
}
