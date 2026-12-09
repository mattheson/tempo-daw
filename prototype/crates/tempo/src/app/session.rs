//! Modal interactive pointer-drag sessions (clip move/trim/Alt-duplicate, loop brace, track gain,
//! and tempo) paired with lazy single-step undo capture and `Esc` rollback.
//!
//! All drag state machines live on [`AppState`] here so view closures only project logical-point
//! pointer coordinates into domain units (beats, tracks, slider ratios) and forward gestures.

use tempo_core::{ClipId, Command, CommandOutcome, MIN_CLIP_LENGTH, Tick, TrackId, TrimAnchor};

use super::AppState;
use super::undo::UndoEntry;

#[derive(Clone, Copy, Debug)]
enum ClipDragKind {
    Move { alt_duplicate_pending: bool },
    /// Left-edge trim; `orig_source_offset` is in asset-native sample frames (`u64`).
    TrimLeft { orig_source_offset: u64 },
    TrimRight { orig_length: Tick },
}

/// Active clip move/trim drag parameters (`grab_beat` in quarter-note beats, `orig_start` in [`Tick`]s).
#[derive(Clone, Copy, Debug)]
struct ClipDrag {
    clip_id: ClipId,
    grab_beat: f64,
    orig_start: Tick,
    kind: ClipDragKind,
}

/// Which handle of the arrangement loop brace is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoopDragKind {
    Move,
    ResizeLeft,
    ResizeRight,
}

/// Active loop-region drag parameters (`grab_beat` in quarter-note beats, bounds in [`Tick`]s).
#[derive(Clone, Copy, Debug)]
struct LoopDrag {
    grab_beat: f64,
    orig_start: Tick,
    orig_end: Tick,
    kind: LoopDragKind,
}

#[derive(Clone, Copy, Debug)]
enum SessionKind {
    Clip(ClipDrag),
    Loop(LoopDrag),
    TrackGain,
    Tempo,
}

/// Single source of truth for an active modal pointer-drag session (drag parameters + lazily
/// captured pre-edit rollback snapshot), preventing drag state and undo transactions from ever
/// drifting apart.
pub(super) struct InteractiveSession {
    kind: SessionKind,
    pre_edit: Option<UndoEntry>,
}

impl InteractiveSession {
    pub(super) fn pre_edit(&self) -> Option<&UndoEntry> {
        self.pre_edit.as_ref()
    }
}

impl AppState {
    /// Returns `true` while a modal interactive pointer-drag session (clip, loop, gain, or BPM) is active.
    pub fn is_in_session(&self) -> bool {
        self.session.is_some()
    }

    /// Clip currently being moved or trimmed in an active drag session, if any.
    ///
    /// After an Alt-drag duplicate promotes to the newly created clone, this returns the clone's
    /// [`ClipId`] rather than the original clip whose hitbox still holds pointer capture.
    pub fn active_drag_clip(&self) -> Option<ClipId> {
        self.clip_drag().map(|d| d.clip_id)
    }

    /// Begin a clip move (or deferred Alt-duplicate) drag session anchored at `grab_beat` (quarter-note beats).
    pub fn begin_clip_move(&mut self, clip_id: ClipId, grab_beat: f64, alt_duplicate: bool) {
        self.begin_clip_drag(clip_id, grab_beat, |_| ClipDragKind::Move {
            alt_duplicate_pending: alt_duplicate,
        });
    }

    /// Begin a left-edge clip trim drag session anchored at `grab_beat` (quarter-note beats).
    pub fn begin_clip_trim_left(&mut self, clip_id: ClipId, grab_beat: f64) {
        self.begin_clip_drag(clip_id, grab_beat, |clip| ClipDragKind::TrimLeft {
            orig_source_offset: clip.source_offset_samples,
        });
    }

    /// Begin a right-edge clip trim drag session anchored at `grab_beat` (quarter-note beats).
    pub fn begin_clip_trim_right(&mut self, clip_id: ClipId, grab_beat: f64) {
        self.begin_clip_drag(clip_id, grab_beat, |clip| ClipDragKind::TrimRight {
            orig_length: clip.length,
        });
    }

    /// Advance an active clip move/trim drag to `cursor_beat` (quarter-note beats) and optional `target_track`.
    ///
    /// `target_track` is only required for move/Alt-duplicate drags; trim drags ignore it so
    /// vertical pointer drift outside track lanes never interrupts trimming.
    pub fn drag_clip(
        &mut self,
        cursor_beat: f64,
        target_track: Option<TrackId>,
        bypass_snap: bool,
    ) {
        let Some(mut drag) = self.clip_drag() else {
            return;
        };
        let delta_beats = cursor_beat - drag.grab_beat;

        match drag.kind {
            ClipDragKind::Move {
                alt_duplicate_pending,
            } => {
                let Some(target_track) = target_track else {
                    return;
                };
                let target_start = self
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);

                // Defer Alt-duplication until the pointer reaches a valid, distinct slot so accidental
                // Alt-clicks, tiny snapped drags, or off-track drags never create a no-op duplicate.
                if alt_duplicate_pending {
                    let Some(orig_track) = self.project.clip(drag.clip_id).map(|c| c.track_id)
                    else {
                        return;
                    };
                    if target_track == orig_track && target_start == drag.orig_start {
                        return;
                    }
                    if let CommandOutcome::CreatedClip(new_id) =
                        self.apply_session_command(Command::DuplicateClip {
                            clip_id: drag.clip_id,
                            track_id: target_track,
                            start: target_start,
                        })
                    {
                        drag.clip_id = new_id;
                        self.selected_clip = Some(new_id);
                        drag.kind = ClipDragKind::Move {
                            alt_duplicate_pending: false,
                        };
                        self.update_clip_drag(drag);
                    }
                    return;
                }

                self.apply_session_command(Command::MoveClip {
                    clip_id: drag.clip_id,
                    track_id: target_track,
                    start: target_start,
                });
            }
            ClipDragKind::TrimLeft { orig_source_offset } => {
                let new_start = self
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);
                self.apply_session_command(Command::TrimClipLeft {
                    clip_id: drag.clip_id,
                    new_start,
                    anchor: Some(TrimAnchor {
                        start: drag.orig_start,
                        source_offset_samples: orig_source_offset,
                    }),
                });
            }
            ClipDragKind::TrimRight { orig_length } => {
                let target_end = self.viewport.snap_tick(
                    (drag.orig_start + orig_length).to_beats() + delta_beats,
                    bypass_snap,
                );
                let new_length = (target_end - drag.orig_start).max(MIN_CLIP_LENGTH);
                self.apply_session_command(Command::TrimClipRight {
                    clip_id: drag.clip_id,
                    new_length,
                });
            }
        }
    }

    /// Begin a loop-brace move or edge-resize drag session anchored at `grab_beat` (quarter-note beats).
    pub(crate) fn begin_loop_drag(&mut self, kind: LoopDragKind, grab_beat: f64) {
        let lr = &self.project.loop_region;
        let drag = LoopDrag {
            grab_beat,
            orig_start: lr.start,
            orig_end: lr.end,
            kind,
        };
        self.begin_session(SessionKind::Loop(drag));
    }

    /// Advance an active loop-brace drag to `cursor_beat` (quarter-note beats), preserving loop enabled state.
    pub fn drag_loop(&mut self, cursor_beat: f64, bypass_snap: bool) {
        let Some(drag) = self.loop_drag() else {
            return;
        };
        let delta_beats = cursor_beat - drag.grab_beat;
        let (start, end) = match drag.kind {
            LoopDragKind::Move => {
                let len = drag.orig_end - drag.orig_start;
                let new_start = self
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);
                (new_start, new_start + len)
            }
            LoopDragKind::ResizeLeft => {
                let raw_start = self
                    .viewport
                    .snap_tick(drag.orig_start.to_beats() + delta_beats, bypass_snap);
                let max_start = (drag.orig_end - MIN_CLIP_LENGTH).max(Tick::ZERO);
                (raw_start.min(max_start), drag.orig_end)
            }
            LoopDragKind::ResizeRight => {
                let raw_end = self
                    .viewport
                    .snap_tick(drag.orig_end.to_beats() + delta_beats, bypass_snap);
                (
                    drag.orig_start,
                    raw_end.max(drag.orig_start + MIN_CLIP_LENGTH),
                )
            }
        };
        self.apply_session_command(Command::SetLoopRegion {
            start,
            end,
            enabled: None,
        });
    }

    /// Begin a track-gain rail drag session and immediately apply the initial clicked `gain` (`0.0..=1.0`).
    pub fn begin_track_gain_drag(&mut self, track_id: TrackId, gain: f32) {
        self.begin_session(SessionKind::TrackGain);
        self.drag_track_gain(track_id, gain);
    }

    /// Update a track's linear `gain` (`0.0..=1.0`) within an active track-gain drag session.
    pub fn drag_track_gain(&mut self, track_id: TrackId, gain: f32) {
        if !matches!(self.session.as_ref().map(|s| s.kind), Some(SessionKind::TrackGain)) {
            return;
        }
        self.apply_session_command(Command::SetTrackGain {
            track_id,
            gain: gain.clamp(0.0, 1.0),
        });
    }

    /// Begin a BPM drag session from the transport tempo control.
    pub fn begin_tempo_drag(&mut self) {
        self.begin_session(SessionKind::Tempo);
    }

    /// Adjust tempo by `delta_bpm` within an active BPM drag session (clamped to `20.0..=400.0` BPM).
    pub fn drag_tempo(&mut self, delta_bpm: f64) {
        if !matches!(self.session.as_ref().map(|s| s.kind), Some(SessionKind::Tempo)) {
            return;
        }
        let next = (self.project.tempo.bpm + delta_bpm).clamp(20.0, 400.0);
        self.apply_session_command(Command::SetTempo(next));
    }

    /// Finalize an active drag session: resolves clip overlaps for clip drags, pushes one
    /// coalesced undo step, prunes unreachable assets, and flushes deferred ready imports.
    pub fn commit_session(&mut self) {
        if let Some(drag) = self.clip_drag() {
            self.apply_session_command(Command::ResolveClipOverlaps(drag.clip_id));
        }
        let Some(session) = self.session.take() else {
            return;
        };
        if let Some(pre_edit) = session.pre_edit {
            self.undo.push(pre_edit);
        }
        self.prune_unreferenced_assets();
        self.flush_ready_imports();
    }

    /// Abort an in-flight drag session (e.g. on `Esc`), rolling back to its `pre_edit` snapshot
    /// without polluting undo or redo history, then flushing deferred ready imports.
    pub fn cancel_session(&mut self) -> bool {
        let Some(session) = self.session.take() else {
            return false;
        };
        if let Some(pre_edit) = session.pre_edit {
            self.restore_undo_entry(pre_edit);
            self.prune_unreferenced_assets();
        }
        self.flush_ready_imports();
        true
    }

    fn begin_clip_drag(
        &mut self,
        clip_id: ClipId,
        grab_beat: f64,
        make_kind: impl FnOnce(&tempo_core::AudioClip) -> ClipDragKind,
    ) {
        self.commit_session();
        let Some(clip) = self.project.clip(clip_id) else {
            return;
        };
        let drag = ClipDrag {
            clip_id,
            grab_beat,
            orig_start: clip.start,
            kind: make_kind(clip),
        };
        // Select before opening the session so the lazily captured `pre_edit` snapshot keeps the
        // grabbed clip selected if the drag is later undone or cancelled.
        self.selected_clip = Some(clip_id);
        self.begin_session(SessionKind::Clip(drag));
    }

    fn begin_session(&mut self, kind: SessionKind) {
        self.commit_session();
        self.undo.break_scroll_coalesce();
        self.session = Some(InteractiveSession {
            kind,
            pre_edit: None,
        });
    }

    /// Apply a [`Command`] within an active drag session, lazily capturing one `pre_edit` snapshot
    /// on the first non-`NoOp` mutation. Returns [`CommandOutcome::NoOp`] if no session is active.
    fn apply_session_command(&mut self, cmd: Command) -> CommandOutcome {
        let Some(session) = &self.session else {
            return CommandOutcome::NoOp;
        };
        let pre_edit = session.pre_edit.is_none().then(|| self.capture_undo_entry());

        let outcome = self.project.apply(cmd, &self.assets);
        if outcome != CommandOutcome::NoOp {
            if let Some(entry) = pre_edit {
                if let Some(session) = &mut self.session {
                    session.pre_edit.get_or_insert(entry);
                }
            }
            self.after_project_mutation();
        }
        outcome
    }

    fn clip_drag(&self) -> Option<ClipDrag> {
        match self.session.as_ref().map(|s| s.kind) {
            Some(SessionKind::Clip(drag)) => Some(drag),
            _ => None,
        }
    }

    fn update_clip_drag(&mut self, drag: ClipDrag) {
        if let Some(session) = &mut self.session {
            if matches!(session.kind, SessionKind::Clip(_)) {
                session.kind = SessionKind::Clip(drag);
            }
        }
    }

    fn loop_drag(&self) -> Option<LoopDrag> {
        match self.session.as_ref().map(|s| s.kind) {
            Some(SessionKind::Loop(drag)) => Some(drag),
            _ => None,
        }
    }
}
