use std::time::{Duration, Instant};

use tempo_model::{AudioAssetId, ClipId, Project, Tick};

const MAX_UNDO_HISTORY: usize = 100;

#[derive(Clone)]
pub(super) struct UndoEntry {
    pub project: Project,
    pub selected_clip: Option<ClipId>,
}

enum Transaction {
    /// Held interactive pointer drag (clip, loop brace, gain fader, BPM drag).
    /// Blocks undo/redo and unrelated document edits until committed or cancelled (`Esc`).
    Interactive { pre_edit: Option<UndoEntry> },
    /// Short-lived non-modal input burst (e.g. trackpad BPM momentum scroll).
    /// Auto-commits on timeout or before any unrelated edit, undo/redo, or interactive drag.
    Coalesced {
        pre_edit: Option<UndoEntry>,
        last_event_at: Instant,
    },
}

impl Transaction {
    fn pre_edit(&self) -> &Option<UndoEntry> {
        match self {
            Transaction::Interactive { pre_edit } | Transaction::Coalesced { pre_edit, .. } => {
                pre_edit
            }
        }
    }

    fn pre_edit_mut(&mut self) -> &mut Option<UndoEntry> {
        match self {
            Transaction::Interactive { pre_edit } | Transaction::Coalesced { pre_edit, .. } => {
                pre_edit
            }
        }
    }

    fn into_pre_edit(self) -> Option<UndoEntry> {
        match self {
            Transaction::Interactive { pre_edit } | Transaction::Coalesced { pre_edit, .. } => {
                pre_edit
            }
        }
    }
}

#[derive(Default)]
pub(super) struct UndoHistory {
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    transaction: Option<Transaction>,
}

impl UndoHistory {
    /// True while a modal interactive pointer drag transaction is open.
    pub fn is_interactive(&self) -> bool {
        matches!(self.transaction, Some(Transaction::Interactive { .. }))
    }

    /// Open a modal interactive transaction (auto-committing any prior non-modal coalesced burst).
    pub fn begin_interactive(&mut self) {
        self.commit_transaction();
        self.transaction = Some(Transaction::Interactive { pre_edit: None });
    }

    /// Continue or open a non-modal coalesced burst (returns `false` if a modal drag is active).
    pub fn continue_coalesced(&mut self, now: Instant, window: Duration) -> bool {
        match &mut self.transaction {
            Some(Transaction::Interactive { .. }) => false,
            Some(Transaction::Coalesced { last_event_at, .. })
                if now.saturating_duration_since(*last_event_at) <= window =>
            {
                *last_event_at = now;
                true
            }
            _ => {
                self.commit_transaction();
                self.transaction = Some(Transaction::Coalesced {
                    pre_edit: None,
                    last_event_at: now,
                });
                true
            }
        }
    }

    /// Commit any open transaction (interactive or coalesced), pushing its pre-edit snapshot if dirty.
    pub fn commit_transaction(&mut self) {
        if let Some(entry) = self.transaction.take().and_then(Transaction::into_pre_edit) {
            self.push(entry);
        }
    }

    /// Commit an open `Coalesced` transaction without disturbing an open `Interactive` drag.
    pub fn commit_coalesced(&mut self) {
        if matches!(self.transaction, Some(Transaction::Coalesced { .. })) {
            self.commit_transaction();
        }
    }

    /// Auto-commit a `Coalesced` transaction once its quiet window expires (never touches `Interactive`).
    pub fn expire_coalesced(&mut self, now: Instant, window: Duration) {
        if let Some(Transaction::Coalesced { last_event_at, .. }) = self.transaction {
            if now.saturating_duration_since(last_event_at) > window {
                self.commit_transaction();
            }
        }
    }

    /// Abort an open `Interactive` transaction and return its pre-edit snapshot for rollback
    /// without pushing anything onto the undo or redo stacks.
    pub fn cancel_interactive(&mut self) -> Option<UndoEntry> {
        if self.is_interactive() {
            self.transaction.take().and_then(Transaction::into_pre_edit)
        } else {
            None
        }
    }

    pub fn should_capture(&self, undoable: bool) -> bool {
        if !undoable {
            return false;
        }
        match &self.transaction {
            None => true,
            Some(tx) => tx.pre_edit().is_none(),
        }
    }

    pub fn record_pre_edit(&mut self, entry: UndoEntry) {
        if let Some(tx) = &mut self.transaction {
            tx.pre_edit_mut().get_or_insert(entry);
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
        debug_assert!(!self.is_interactive());
        self.commit_coalesced();
        let prev = self.undo_stack.pop()?;
        self.redo_stack.push(capture());
        Some(prev)
    }

    pub fn redo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        debug_assert!(!self.is_interactive());
        self.commit_coalesced();
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(capture());
        Some(next)
    }

    pub fn references_asset(&self, asset_id: AudioAssetId) -> bool {
        self.undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .chain(self.transaction.iter().filter_map(|tx| tx.pre_edit().as_ref()))
            .any(|entry| entry.project.references_asset(asset_id))
    }

    /// Update placeholder clip length across stored snapshots when a headerless audio file's
    /// true duration becomes known on decode completion.
    pub fn expand_clips_to_free_space(&mut self, asset_id: AudioAssetId, full_len: Tick) {
        for entry in self
            .undo_stack
            .iter_mut()
            .chain(self.redo_stack.iter_mut())
            .chain(
                self.transaction
                    .iter_mut()
                    .filter_map(|tx| tx.pre_edit_mut().as_mut()),
            )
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
            .chain(
                self.transaction
                    .iter_mut()
                    .filter_map(|tx| tx.pre_edit_mut().as_mut()),
            )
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
    fn interactive_transaction_coalesces_and_supports_cancel_rollback() {
        let mut history = UndoHistory::default();
        history.begin_interactive();
        assert!(history.is_interactive());
        assert!(history.should_capture(true));
        history.record_pre_edit(entry(120.0, None));
        assert!(!history.should_capture(true));

        // Cancelling rolls back pre-edit without pushing to undo or redo stacks.
        let rolled_back = history.cancel_interactive().expect("pre_edit returned");
        assert_eq!(rolled_back.project.tempo.bpm, 120.0);
        assert!(!history.is_interactive());
        assert!(history.undo_stack.is_empty());
        assert!(history.redo_stack.is_empty());

        // Committing pushes one coalesced entry.
        history.begin_interactive();
        history.record_pre_edit(entry(125.0, None));
        history.commit_transaction();
        assert_eq!(history.undo_stack.len(), 1);
        assert_eq!(history.undo_stack[0].project.tempo.bpm, 125.0);
    }

    #[test]
    fn coalesced_transaction_auto_commits_before_unrelated_edits_and_cannot_interrupt_interactive() {
        let mut history = UndoHistory::default();
        let t0 = Instant::now();
        let window = Duration::from_millis(600);

        assert!(history.continue_coalesced(t0, window));
        history.record_pre_edit(entry(120.0, None));
        assert!(history.continue_coalesced(t0 + Duration::from_millis(100), window));
        assert!(!history.should_capture(true));

        // Unrelated edit commits the coalesced burst cleanly first.
        history.commit_coalesced();
        assert_eq!(history.undo_stack.len(), 1);
        assert!(history.should_capture(true));

        // During an interactive transaction, coalesced bursts and expiry cannot disturb it.
        history.begin_interactive();
        history.record_pre_edit(entry(122.0, None));
        assert!(!history.continue_coalesced(t0 + Duration::from_secs(2), window));
        history.expire_coalesced(t0 + Duration::from_secs(10), window);
        assert!(history.is_interactive());
        assert_eq!(history.undo_stack.len(), 1);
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
