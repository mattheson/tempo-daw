use std::time::{Duration, Instant};

use tempo_model::{AudioAssetId, ClipId, Project};

const MAX_UNDO_HISTORY: usize = 100;

#[derive(Clone)]
pub(super) struct UndoEntry {
    pub project: Project,
    pub selected_clip: Option<ClipId>,
}

/// Short-lived non-modal input burst (e.g. trackpad BPM momentum scroll) that coalesces
/// consecutive ticks into a single undo entry and auto-commits on timeout or unrelated edits.
struct CoalescedBurst {
    pre_edit: Option<UndoEntry>,
    last_event_at: Instant,
}

#[derive(Default)]
pub(super) struct UndoHistory {
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    coalesced: Option<CoalescedBurst>,
    /// Set whenever any stored history snapshot (or clip reference inside one) is discarded,
    /// ensuring `AppState` prunes now-unreachable entries from `AssetStore`.
    needs_asset_prune: bool,
}

impl UndoHistory {
    /// Continue or open a non-modal coalesced burst, auto-committing any expired previous burst.
    pub fn continue_coalesced(&mut self, now: Instant, window: Duration) {
        if let Some(burst) = &mut self.coalesced {
            if now.saturating_duration_since(burst.last_event_at) <= window {
                burst.last_event_at = now;
                return;
            }
        }
        self.commit_coalesced();
        self.coalesced = Some(CoalescedBurst {
            pre_edit: None,
            last_event_at: now,
        });
    }

    /// Commit any open coalesced burst, pushing its pre-edit snapshot onto the undo stack if dirty.
    pub fn commit_coalesced(&mut self) {
        if let Some(entry) = self.coalesced.take().and_then(|b| b.pre_edit) {
            self.push(entry);
        }
    }

    /// Auto-commit an open coalesced burst once its quiet window has elapsed.
    pub fn expire_coalesced(&mut self, now: Instant, window: Duration) {
        if let Some(burst) = &self.coalesced {
            if now.saturating_duration_since(burst.last_event_at) > window {
                self.commit_coalesced();
            }
        }
    }

    pub fn should_capture(&self, undoable: bool) -> bool {
        if !undoable {
            return false;
        }
        match &self.coalesced {
            None => true,
            Some(burst) => burst.pre_edit.is_none(),
        }
    }

    pub fn record_pre_edit(&mut self, entry: UndoEntry) {
        if let Some(burst) = &mut self.coalesced {
            burst.pre_edit.get_or_insert(entry);
            self.clear_redo();
        } else {
            self.push(entry);
        }
    }

    pub fn push(&mut self, entry: UndoEntry) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
            self.needs_asset_prune = true;
        }
        self.undo_stack.push(entry);
        self.clear_redo();
    }

    fn clear_redo(&mut self) {
        if !self.redo_stack.is_empty() {
            self.redo_stack.clear();
            self.needs_asset_prune = true;
        }
    }

    /// Returns `true` if any stored history snapshot or clip reference was dropped since the
    /// previous call, signaling that `AssetStore` should be pruned.
    pub fn take_needs_asset_prune(&mut self) -> bool {
        std::mem::take(&mut self.needs_asset_prune)
    }

    pub fn undo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        self.commit_coalesced();
        let prev = self.undo_stack.pop()?;
        self.redo_stack.push(capture());
        Some(prev)
    }

    pub fn redo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        self.commit_coalesced();
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(capture());
        Some(next)
    }

    pub fn references_asset(&self, asset_id: AudioAssetId) -> bool {
        self.undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .chain(self.coalesced.iter().filter_map(|b| b.pre_edit.as_ref()))
            .any(|entry| entry.project.references_asset(asset_id))
    }

    /// Update placeholder clip length across stored snapshots when a headerless audio file's
    /// true duration becomes known on decode completion.
    pub fn expand_clips_to_free_space(
        &mut self,
        asset_id: AudioAssetId,
        total_frames: u64,
        sample_rate: u32,
    ) {
        for entry in self
            .undo_stack
            .iter_mut()
            .chain(self.redo_stack.iter_mut())
            .chain(
                self.coalesced
                    .iter_mut()
                    .filter_map(|b| b.pre_edit.as_mut()),
            )
        {
            entry
                .project
                .expand_clips_to_free_space(asset_id, total_frames, sample_rate);
        }
    }

    /// Remove placeholder clips for an asset whose background decode failed after header probe.
    pub fn remove_clips_for_asset(&mut self, asset_id: AudioAssetId) {
        for entry in self
            .undo_stack
            .iter_mut()
            .chain(self.redo_stack.iter_mut())
            .chain(
                self.coalesced
                    .iter_mut()
                    .filter_map(|b| b.pre_edit.as_mut()),
            )
        {
            if entry.project.remove_clips_for_asset(asset_id) {
                self.needs_asset_prune = true;
                if entry
                    .selected_clip
                    .is_some_and(|cid| entry.project.clip(cid).is_none())
                {
                    entry.selected_clip = None;
                }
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
    fn coalesced_burst_auto_commits_before_unrelated_edits_and_on_expiry() {
        let mut history = UndoHistory::default();
        let t0 = Instant::now();
        let window = Duration::from_millis(600);

        history.continue_coalesced(t0, window);
        assert!(history.should_capture(true));
        history.record_pre_edit(entry(120.0, None));
        history.continue_coalesced(t0 + Duration::from_millis(100), window);
        assert!(!history.should_capture(true));

        // Unrelated edit commits the coalesced burst cleanly first.
        history.commit_coalesced();
        assert_eq!(history.undo_stack.len(), 1);
        assert!(history.should_capture(true));

        // Timeout commits a second coalesced burst cleanly.
        history.continue_coalesced(t0 + Duration::from_secs(1), window);
        history.record_pre_edit(entry(125.0, None));
        history.expire_coalesced(t0 + Duration::from_secs(2), window);
        assert_eq!(history.undo_stack.len(), 2);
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
        assert!(history.take_needs_asset_prune());
        assert!(!history.take_needs_asset_prune());
    }

    #[test]
    fn coalesced_record_pre_edit_clears_redo_and_flags_asset_prune() {
        let mut history = UndoHistory::default();
        let t0 = Instant::now();
        let window = Duration::from_millis(600);

        history.push(entry(120.0, None));
        assert!(!history.take_needs_asset_prune());
        assert!(history.undo(|| entry(130.0, None)).is_some());
        assert_eq!(history.redo_stack.len(), 1);

        // Opening and recording a coalesced burst invalidates redo immediately and flags prune.
        history.continue_coalesced(t0, window);
        history.record_pre_edit(entry(120.0, None));
        assert!(history.redo_stack.is_empty());
        assert!(history.take_needs_asset_prune());
        assert!(!history.take_needs_asset_prune());
    }

    #[test]
    fn expired_coalesced_eviction_flags_asset_prune() {
        let mut history = UndoHistory::default();
        let t0 = Instant::now();
        let window = Duration::from_millis(600);

        for i in 0..MAX_UNDO_HISTORY {
            history.push(entry(80.0 + i as f64, None));
        }
        assert!(!history.take_needs_asset_prune());

        history.continue_coalesced(t0, window);
        history.record_pre_edit(entry(180.0, None));
        assert!(!history.take_needs_asset_prune());

        // Committing on expiry evicts the oldest undo snapshot and flags prune.
        history.expire_coalesced(t0 + Duration::from_secs(1), window);
        assert!(history.take_needs_asset_prune());
        assert!(!history.take_needs_asset_prune());
    }
}
