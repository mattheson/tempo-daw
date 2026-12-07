use tempo_model::{AudioAssetId, ClipId, Project, Tick};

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
    in_undo_gesture: bool,
    pending_gesture_entry: Option<UndoEntry>,
}

impl UndoHistory {
    pub fn begin_gesture(&mut self) {
        self.finish_gesture();
        self.in_undo_gesture = true;
    }

    pub fn finish_gesture(&mut self) {
        self.in_undo_gesture = false;
        if let Some(entry) = self.pending_gesture_entry.take() {
            self.push(entry);
        }
    }

    pub fn should_capture(&self, undoable: bool) -> bool {
        undoable && (!self.in_undo_gesture || self.pending_gesture_entry.is_none())
    }

    pub fn record_pre_edit(&mut self, entry: UndoEntry) {
        if self.in_undo_gesture {
            self.pending_gesture_entry.get_or_insert(entry);
        } else {
            self.push(entry);
        }
    }

    pub fn push(&mut self, entry: UndoEntry) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(entry);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        let prev = self.undo_stack.pop()?;
        self.redo_stack.push(capture());
        Some(prev)
    }

    pub fn redo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(capture());
        Some(next)
    }

    pub fn references_asset(&self, asset_id: AudioAssetId) -> bool {
        self.undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .chain(self.pending_gesture_entry.iter())
            .any(|entry| entry.project.references_asset(asset_id))
    }

    /// Update placeholder clip length across stored snapshots when a headerless audio file's
    /// true duration becomes known on decode completion.
    pub fn expand_clips_to_free_space(&mut self, asset_id: AudioAssetId, full_len: Tick) {
        for entry in self
            .undo_stack
            .iter_mut()
            .chain(self.redo_stack.iter_mut())
            .chain(self.pending_gesture_entry.iter_mut())
        {
            entry.project.expand_clips_to_free_space(asset_id, full_len);
        }
    }

    /// Remove placeholder clips for an asset whose background decode failed after header probe.
    pub fn remove_clips_for_asset(&mut self, asset_id: AudioAssetId) {
        for entry in self
            .undo_stack
            .iter_mut()
            .chain(self.redo_stack.iter_mut())
            .chain(self.pending_gesture_entry.iter_mut())
        {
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
    fn gesture_coalesces_edits_into_one_entry() {
        let mut history = UndoHistory::default();
        history.begin_gesture();
        assert!(history.should_capture(true));
        history.record_pre_edit(entry(120.0, None));
        assert!(!history.should_capture(true));
        history.finish_gesture();

        assert_eq!(history.undo_stack.len(), 1);
        assert_eq!(history.undo_stack[0].project.tempo.bpm, 120.0);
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
        for i in 0..MAX_UNDO_HISTORY + 25 {
            history.push(entry(100.0 + i as f64, None));
        }

        assert_eq!(history.undo_stack.len(), MAX_UNDO_HISTORY);
        assert_eq!(history.undo_stack.first().unwrap().project.tempo.bpm, 125.0);
        assert_eq!(
            history.undo_stack.last().unwrap().project.tempo.bpm,
            100.0 + (MAX_UNDO_HISTORY + 24) as f64
        );
    }
}
