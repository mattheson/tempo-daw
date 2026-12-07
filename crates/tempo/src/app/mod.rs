mod action;
mod bounce;
mod import;
mod meters;
mod undo;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tempo_core::{
    AssetStore, AudioAssetId, AudioData, AudioHost, ClipId, Command, CommandOutcome,
    DEFAULT_SAMPLE_RATE, MIN_CLIP_LENGTH, Project, Tick, TrackId,
};

use crate::jobs::{JobEvent, JobRunner, WakeFn};
use crate::ui::{Modifiers, Rect};
use crate::viewport::Viewport;
use crate::waveform::MipPyramid;

pub use action::{ActionAvailability, AppAction};
pub use bounce::BounceStatus;
pub use import::{IMPORT_ERROR_SECS, ImportOverlay, ImportVisual};
pub use meters::MeterBallistics;
use bounce::BounceJob;
use import::{DropOutcome, ImportManager, ReadyCommit};
use meters::MeterBank;
use undo::{UndoEntry, UndoHistory};

/// Window within which consecutive BPM scroll ticks coalesce into one undo entry.
const SCROLL_UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug, Default)]
struct SessionCursor {
    playhead: Tick,
    insert_marker: Tick,
    paused_playhead: Tick,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum DragKind {
    Move { alt_duplicate_pending: bool },
    TrimLeft { orig_source_offset: u64 },
    TrimRight { orig_length: Tick },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ClipDrag {
    pub(crate) clip_id: ClipId,
    pub(crate) grab_beat: f64,
    pub(crate) orig_start: Tick,
    pub(crate) kind: DragKind,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum LoopDragKind {
    Move,
    ResizeLeft,
    ResizeRight,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopDrag {
    pub(crate) grab_beat: f64,
    pub(crate) orig_start: Tick,
    pub(crate) orig_end: Tick,
    pub(crate) kind: LoopDragKind,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum SessionKind {
    Clip(ClipDrag),
    Loop(LoopDrag),
    TrackGain,
    Tempo,
}

/// Single source of truth for an active modal pointer-drag session (drag parameters + pre-edit
/// rollback snapshot), preventing drag state and undo transactions from ever drifting apart.
struct InteractiveSession {
    kind: SessionKind,
    pre_edit: Option<UndoEntry>,
}

/// Application state passed mutably into element event handlers.
pub struct AppState {
    project: Project,
    assets: AssetStore,
    pub viewport: Viewport,
    pub selected_clip: Option<ClipId>,
    meters: MeterBank,
    cursor: SessionCursor,
    audio: Option<AudioHost>,
    audio_dirty: bool,
    undo: UndoHistory,
    bounce: BounceJob,
    imports: ImportManager,
    jobs: JobRunner,
    session: Option<InteractiveSession>,
}

impl AppState {
    pub fn demo() -> Self {
        Self::demo_with_audio(true)
    }

    pub fn demo_offline() -> Self {
        Self::demo_with_audio(false)
    }

    fn demo_with_audio(start_audio: bool) -> Self {
        let (project, assets) = Project::demo();
        let track_count = project.tracks.len();
        let audio = if start_audio {
            match AudioHost::start(&project, &assets) {
                Ok(host) => Some(host),
                Err(err) => {
                    eprintln!("audio disabled: {err}");
                    None
                }
            }
        } else {
            None
        };
        Self {
            project,
            assets,
            viewport: Viewport::new(),
            selected_clip: None,
            meters: MeterBank::new(track_count),
            cursor: SessionCursor::default(),
            audio,
            audio_dirty: false,
            undo: UndoHistory::default(),
            bounce: BounceJob::new(),
            imports: ImportManager::default(),
            jobs: JobRunner::new(),
            session: None,
        }
    }

    /// Attach the platform UI wake callback for background worker completions.
    pub fn configure_background_jobs(&mut self, waker: WakeFn) {
        self.jobs.configure(waker);
    }

    /// Cancel and join background workers and stop the audio stream cleanly before process exit.
    /// Idempotent so AppKit's window-close and app-terminate hooks can both invoke it safely.
    pub fn shutdown(&mut self) {
        self.imports.cancel_all();
        self.jobs.shutdown();
        self.audio = None;
    }

    pub fn pending_imports(&self) -> usize {
        self.imports.pending_loading_count()
    }

    /// Active timeline overlays for hover previews, pinned loading beacons, and error markers.
    pub fn import_overlays(&self) -> Vec<ImportOverlay<'_>> {
        self.imports.overlays(Instant::now())
    }

    /// Drain worker-built CPU mipmap pyramids to upload to the GPU before first paint.
    pub fn take_pending_gpu_uploads(&mut self) -> Vec<(AudioAssetId, Arc<AudioData>, MipPyramid)> {
        self.imports.take_pending_gpu_uploads()
    }

    /// True if `asset_id` is referenced by `AssetStore` or any active hover/queued import preview.
    pub fn retains_waveform_asset(&self, asset_id: AudioAssetId) -> bool {
        self.assets.get(asset_id).is_some() || self.imports.references_asset(asset_id)
    }

    /// Read-only view of the pure document state; all mutations flow through `apply(Command)`.
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Read-only view of the non-undoable audio media pool.
    pub fn assets(&self) -> &AssetStore {
        &self.assets
    }

    /// Drop any media assets no longer referenced by the live project, active session, or history.
    fn prune_unreferenced_assets(&mut self) {
        let project = &self.project;
        let undo = &self.undo;
        let session_entry = self.session.as_ref().and_then(|s| s.pre_edit.as_ref());
        self.assets.retain(|id| {
            project.references_asset(id)
                || undo.references_asset(id)
                || session_entry.is_some_and(|e| e.project.references_asset(id))
        });
    }

    pub fn playhead(&self) -> Tick {
        self.cursor.playhead
    }

    pub fn insert_marker(&self) -> Tick {
        self.cursor.insert_marker
    }

    pub fn bounce_status(&self) -> &BounceStatus {
        self.bounce.status()
    }

    /// True while a modal interactive pointer-drag session (clip, loop, gain, BPM) is active.
    pub fn is_in_session(&self) -> bool {
        self.session.is_some()
    }

    /// Single gate for checking whether an action with `availability` is permitted in the current mode.
    pub fn can_perform(&self, availability: ActionAvailability) -> bool {
        match availability {
            ActionAvailability::Always => true,
            ActionAvailability::RequiresIdle => !self.is_in_session(),
        }
    }

    /// Central dispatch for all user-facing actions, enforcing `AppAction::availability()` in one place.
    pub fn perform(&mut self, action: AppAction) -> bool {
        if !self.can_perform(action.availability()) {
            return false;
        }
        match action {
            AppAction::TogglePlayback => {
                self.toggle_playback_from(self.cursor.insert_marker);
                true
            }
            AppAction::ContinueFromPause => {
                self.toggle_playback_from(self.cursor.paused_playhead);
                true
            }
            AppAction::ReturnToZero => {
                self.seek_ruler(Tick::ZERO);
                true
            }
            AppAction::ClearMasterClip => {
                self.clear_master_clip();
                true
            }
            AppAction::ZoomAt {
                cursor_x,
                timeline_x,
                factor,
            } => {
                self.viewport.zoom_at(cursor_x, timeline_x, factor);
                true
            }
            AppAction::ResetViewport => {
                self.viewport.reset();
                true
            }
            AppAction::ClearSelection => self.clear_selection(),
            AppAction::Undo => self.undo(),
            AppAction::Redo => self.redo(),
            AppAction::DeleteSelectedClip => self.delete_selected_clip(),
            AppAction::DuplicateSelectedClip => self.duplicate_selected_clip(),
            AppAction::SplitSelectedClipAtMarker => self.split_selected_clip_at_marker(),
            AppAction::ToggleLoop => {
                self.apply_command(Command::ToggleLoop) != CommandOutcome::NoOp
            }
            AppAction::ToggleOrLoopSelection => self.toggle_or_loop_selection(),
            AppAction::StartBounce => self.start_bounce(),
            AppAction::ScrollTempo(next_bpm) => {
                self.apply_tempo_scroll(next_bpm) != CommandOutcome::NoOp
            }
            AppAction::ApplyCommand(cmd) => self.apply_command(cmd) != CommandOutcome::NoOp,
            AppAction::ImportAudio {
                path,
                cursor,
                timeline_bounds,
            } => self.queue_audio_import(path, cursor, timeline_bounds),
        }
    }

    /// Open a modal interactive drag session (committing any prior session and closing scroll coalescing).
    pub(crate) fn begin_session(&mut self, kind: SessionKind) {
        self.commit_session();
        self.undo.break_scroll_coalesce();
        self.session = Some(InteractiveSession {
            kind,
            pre_edit: None,
        });
    }

    /// Apply a command within an open interactive drag session, coalescing into its `pre_edit`.
    /// Returns `NoOp` if no session is active (e.g. after `Esc` cancel).
    pub(crate) fn apply_session_command(&mut self, cmd: Command) -> CommandOutcome {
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

    fn capture_undo_entry(&self) -> UndoEntry {
        UndoEntry {
            project: self.project.clone(),
            selected_clip: self.selected_clip,
        }
    }

    fn after_project_mutation(&mut self) {
        if self
            .selected_clip
            .is_some_and(|id| self.project.clip(id).is_none())
        {
            self.selected_clip = None;
        }
        self.prune_unreferenced_assets();
        self.audio_dirty = true;
    }

    /// Apply a standalone (non-session) `Command` and schedule audio engine synchronization.
    fn apply_command(&mut self, cmd: Command) -> CommandOutcome {
        self.undo.break_scroll_coalesce();
        self.apply_non_session(cmd, true)
    }

    /// Apply a tempo scroll increment while coalescing rapid trackpad scroll events into one undo entry.
    fn apply_tempo_scroll(&mut self, next_bpm: f64) -> CommandOutcome {
        let now = Instant::now();
        let capture = !self
            .undo
            .is_coalescing_scroll(now, SCROLL_UNDO_COALESCE_WINDOW);
        let outcome = self.apply_non_session(Command::SetTempo(next_bpm), capture);
        if outcome != CommandOutcome::NoOp {
            self.undo.mark_scroll(now);
        }
        outcome
    }

    fn apply_non_session(&mut self, cmd: Command, capture_undo: bool) -> CommandOutcome {
        debug_assert!(!self.is_in_session());
        let pre_edit = capture_undo.then(|| self.capture_undo_entry());

        let outcome = self.project.apply(cmd, &self.assets);
        if outcome != CommandOutcome::NoOp {
            if let Some(entry) = pre_edit {
                self.undo.push(entry);
            }
            self.after_project_mutation();
        }
        outcome
    }

    fn undo(&mut self) -> bool {
        let project = &self.project;
        let selected_clip = self.selected_clip;
        let Some(prev) = self.undo.undo(|| UndoEntry {
            project: project.clone(),
            selected_clip,
        }) else {
            return false;
        };
        self.restore_undo_entry(prev);
        true
    }

    fn redo(&mut self) -> bool {
        let project = &self.project;
        let selected_clip = self.selected_clip;
        let Some(next) = self.undo.redo(|| UndoEntry {
            project: project.clone(),
            selected_clip,
        }) else {
            return false;
        };
        self.restore_undo_entry(next);
        true
    }

    fn restore_undo_entry(&mut self, entry: UndoEntry) {
        self.project = entry.project;
        self.selected_clip = entry.selected_clip;
        self.session = None;
        self.audio_dirty = true;
    }

    fn set_playhead(&mut self, tick: Tick) {
        let clamped = tick.max(Tick::ZERO);
        if clamped != self.cursor.playhead {
            self.cursor.playhead = clamped;
            if let Some(audio) = self.audio.as_mut() {
                audio.seek_tick(clamped);
            }
        }
    }

    fn start_bounce(&mut self) -> bool {
        let sample_rate = self.sample_rate();
        let Self {
            project,
            assets,
            bounce,
            jobs,
            ..
        } = self;
        bounce.start(project, assets, sample_rate, jobs)
    }

    /// Drain all completed background jobs (bounces and asset decodes).
    pub fn poll_jobs(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = false;
        while let Some(event) = self.jobs.try_recv() {
            match event {
                JobEvent::BounceFinished(result) => {
                    self.bounce.on_finished(result, now);
                    changed = true;
                }
                JobEvent::AssetDecoded { job_id, result } => {
                    let in_session = self.is_in_session();
                    let (matched, ready) = self.imports.on_job_finished(
                        job_id,
                        result,
                        &mut self.assets,
                        in_session,
                        now,
                    );
                    if matched {
                        changed = true;
                    }
                    if let Some(ready) = ready {
                        self.commit_ready_import(ready);
                    }
                }
            }
        }
        changed
    }

    fn commit_ready_import(&mut self, ready: ReadyCommit) -> bool {
        let duration_ticks = self
            .project
            .tempo
            .seconds_to_tick(ready.audio.duration_seconds())
            .max(MIN_CLIP_LENGTH);
        self.assets.insert(ready.asset_id, ready.audio);
        let outcome = self.apply_command(Command::AddAudioClip {
            track_id: ready.track_id,
            name: ready.name,
            asset_id: ready.asset_id,
            start: ready.start,
            length: duration_ticks,
        });
        if let CommandOutcome::CreatedClip(clip_id) = outcome {
            self.selected_clip = Some(clip_id);
            true
        } else {
            self.prune_unreferenced_assets();
            false
        }
    }

    fn flush_ready_imports(&mut self) {
        debug_assert!(!self.is_in_session());
        for ready in self.imports.drain_ready_commits() {
            self.commit_ready_import(ready);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.audio.as_ref().is_some_and(|a| a.is_playing())
    }

    pub fn sample_rate(&self) -> u32 {
        self.audio
            .as_ref()
            .map(|a| a.sample_rate())
            .unwrap_or(DEFAULT_SAMPLE_RATE)
    }

    pub fn is_animating(&self) -> bool {
        self.meters.is_active()
            || self.bounce.has_transient_feedback()
            || self.imports.is_animating()
    }

    pub fn track_meter(&self, track_idx: usize) -> MeterBallistics {
        self.meters.track(track_idx)
    }

    pub fn master_meter(&self) -> MeterBallistics {
        self.meters.master()
    }

    pub fn master_clipped(&self) -> bool {
        self.meters.master_clipped()
    }

    fn clear_master_clip(&mut self) {
        if let Some(audio) = &self.audio {
            let _ = audio.telemetry().take_clipped();
        }
        self.meters.clear_master_clip();
    }

    pub(crate) fn clip_drag(&self) -> Option<ClipDrag> {
        match self.session.as_ref().map(|s| s.kind) {
            Some(SessionKind::Clip(drag)) => Some(drag),
            _ => None,
        }
    }

    pub(crate) fn update_clip_drag(&mut self, drag: ClipDrag) {
        if let Some(session) = &mut self.session {
            if matches!(session.kind, SessionKind::Clip(_)) {
                session.kind = SessionKind::Clip(drag);
            }
        }
    }

    pub(crate) fn loop_drag(&self) -> Option<LoopDrag> {
        match self.session.as_ref().map(|s| s.kind) {
            Some(SessionKind::Loop(drag)) => Some(drag),
            _ => None,
        }
    }

    /// Finalize an active interactive session (resolving clip overlaps and pushing one undo step).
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

    /// Abort an in-flight interactive drag session (e.g. on `Esc`), rolling back to its
    /// pre-drag snapshot without polluting undo or redo history.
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

    /// Loop the selected clip if one is selected (and not already looped); otherwise toggle loop.
    fn toggle_or_loop_selection(&mut self) -> bool {
        if let Some(clip) = self.selected_clip.and_then(|id| self.project.clip(id)) {
            let start = clip.start;
            let end = clip.end();
            let already_looping_clip = self.project.loop_region.enabled
                && self.project.loop_region.start == start
                && self.project.loop_region.end == end;
            if !already_looping_clip {
                return self.apply_command(Command::SetLoopRegion {
                    start,
                    end,
                    enabled: Some(true),
                }) != CommandOutcome::NoOp;
            }
        }
        self.apply_command(Command::ToggleLoop) != CommandOutcome::NoOp
    }

    /// Place the insert marker without interrupting active playback.
    /// When stopped, also moves the playhead and pause position so Space/clock stay in sync.
    pub fn place_insert_marker(&mut self, tick: Tick) {
        let clamped = tick.max(Tick::ZERO);
        self.cursor.insert_marker = clamped;
        if !self.is_playing() {
            self.cursor.paused_playhead = clamped;
            self.set_playhead(clamped);
        }
    }

    /// Seek directly from the ruler (updates both live playhead and insert marker without auto-playing).
    pub fn seek_ruler(&mut self, tick: Tick) {
        let clamped = tick.max(Tick::ZERO);
        self.cursor.paused_playhead = clamped;
        self.cursor.insert_marker = clamped;
        self.set_playhead(clamped);
    }

    fn toggle_playback_from(&mut self, start: Tick) -> bool {
        self.flush_audio_sync();
        if self.is_playing() {
            self.stop_to_insert_marker();
            false
        } else {
            self.cursor.playhead = start;
            if let Some(audio) = self.audio.as_mut() {
                audio.seek_tick(start);
                audio.play();
                audio.is_playing()
            } else {
                false
            }
        }
    }

    fn stop_to_insert_marker(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            let current = audio.playhead_tick(&self.project.tempo);
            self.cursor.paused_playhead = current;
            audio.pause();
        }
        // Park visual playhead on the insert marker while letting the audio pause tail decay cleanly.
        self.cursor.playhead = self.cursor.insert_marker;
    }

    /// Push pending project edits to the audio thread and reclaim any retired snapshot.
    pub fn flush_audio_sync(&mut self) {
        let Some(audio) = self.audio.as_mut() else {
            self.audio_dirty = false;
            return;
        };
        if self.audio_dirty {
            audio.sync_project(&self.project, &self.assets);
            self.audio_dirty = false;
        } else {
            audio.reclaim_retired();
        }
    }

    /// Pull 120 Hz interpolated playhead, atomic meters, and background bounce status.
    pub fn sync_from_audio(&mut self) {
        let now = Instant::now();
        let dt_sec = self.meters.dt_since(now);
        let _ = self.bounce.expire_feedback(now);
        let _ = self.imports.expire_failed(now);

        let track_count = self.project.tracks.len();
        let Some(audio) = self.audio.as_mut() else {
            self.meters.update_silent(track_count, dt_sec);
            return;
        };

        if audio.is_playing() {
            self.cursor.playhead = audio.playhead_tick(&self.project.tempo);
        }

        let telemetry = audio.telemetry();
        self.meters
            .update_from_telemetry(telemetry, track_count, dt_sec);
    }

    pub fn on_resize(&mut self, timeline_h: f32) {
        self.viewport
            .clamp_scroll(self.project.tracks.len(), timeline_h.max(0.0));
    }

    fn delete_selected_clip(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        // `after_project_mutation` clears `selected_clip` once removed, while the pre-edit
        // undo entry captured beforehand preserves the prior selection.
        self.apply_command(Command::DeleteClip(clip_id)) != CommandOutcome::NoOp
    }

    fn duplicate_selected_clip(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        let Some(clip) = self.project.clip(clip_id) else {
            return false;
        };
        let track_id = clip.track_id;
        let next_start = clip.end();
        let pre_edit = self.capture_undo_entry();
        let CommandOutcome::CreatedClip(new_id) = self.project.apply(
            Command::DuplicateClip {
                clip_id,
                track_id,
                start: next_start,
            },
            &self.assets,
        ) else {
            return false;
        };
        self.project
            .apply(Command::ResolveClipOverlaps(new_id), &self.assets);
        self.undo.push(pre_edit);
        self.selected_clip = Some(new_id);
        self.after_project_mutation();
        true
    }

    /// Split the selected clip at `insert_marker`, selecting the newly created right half.
    fn split_selected_clip_at_marker(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        let split_at = self.cursor.insert_marker;
        if let CommandOutcome::CreatedClip(right_id) =
            self.apply_command(Command::SplitClip { clip_id, split_at })
        {
            self.selected_clip = Some(right_id);
            true
        } else {
            false
        }
    }

    fn clear_selection(&mut self) -> bool {
        let had = self.selected_clip.is_some();
        self.selected_clip = None;
        had
    }

    /// Update speculative background decode and live timeline preview while dragging a Finder file.
    /// Performs zero disk I/O on the main thread; returns `(accepted, visual_changed)`.
    pub fn on_drag_hover(
        &mut self,
        path: PathBuf,
        pos: (f32, f32),
        timeline_bounds: Option<Rect>,
    ) -> (bool, bool) {
        if !self.can_perform(ActionAvailability::RequiresIdle) {
            return (false, self.imports.on_drag_exit());
        }
        let target = timeline_bounds.and_then(|tb| self.resolve_timeline_drop_target(pos, tb));
        self.imports
            .on_drag_hover(path, target, &mut self.jobs, Instant::now())
    }

    /// Clear any active Finder drag-hover preview and cancel its in-flight decode if not dropped.
    pub fn on_drag_exit(&mut self) -> bool {
        self.imports.on_drag_exit()
    }

    /// True when the app can accept an audio drop right now and `pos` lies over a valid track row.
    #[cfg(test)]
    pub fn can_accept_audio_drop(&self, pos: (f32, f32), timeline_bounds: Option<Rect>) -> bool {
        self.can_perform(ActionAvailability::RequiresIdle)
            && timeline_bounds
                .and_then(|tb| self.resolve_timeline_drop_target(pos, tb))
                .is_some()
    }

    /// Commit an already-preloaded Finder file immediately, or pin a loading beacon while decoding
    /// on the worker pool (zero main-thread disk I/O).
    fn queue_audio_import(
        &mut self,
        path: PathBuf,
        cursor: Option<(f32, f32)>,
        timeline_bounds: Option<Rect>,
    ) -> bool {
        let target = self.resolve_import_target(cursor, timeline_bounds);
        match self
            .imports
            .on_drop(path, target, &mut self.jobs, Instant::now())
        {
            DropOutcome::CommitNow(ready) => self.commit_ready_import(ready),
            DropOutcome::Pending => true,
            DropOutcome::Rejected => false,
        }
    }

    fn resolve_timeline_drop_target(
        &self,
        pos: (f32, f32),
        tb: Rect,
    ) -> Option<(TrackId, Tick)> {
        let (cx, cy) = pos;
        if !tb.contains(cx, cy) {
            return None;
        }
        let row = self
            .viewport
            .strict_track_row_at_y(cy, tb.y, self.project.tracks.len())?;
        let beat = self.viewport.x_to_beat(cx, tb.x);
        Some((
            self.project.tracks[row].id,
            self.viewport.snap_tick(beat, false),
        ))
    }

    fn resolve_import_target(
        &self,
        cursor: Option<(f32, f32)>,
        timeline_bounds: Option<Rect>,
    ) -> Option<(TrackId, Tick)> {
        if self.project.tracks.is_empty() {
            return None;
        }
        match cursor {
            Some(pos) => timeline_bounds.and_then(|tb| self.resolve_timeline_drop_target(pos, tb)),
            None => Some((self.project.tracks[0].id, self.cursor.playhead)),
        }
    }

    #[cfg(test)]
    fn insert_decoded_audio(
        &mut self,
        name: String,
        audio: std::sync::Arc<AudioData>,
        cursor: Option<(f32, f32)>,
        timeline_bounds: Option<Rect>,
    ) -> bool {
        let Some((track_id, start_tick)) = self.resolve_import_target(cursor, timeline_bounds)
        else {
            return false;
        };
        let duration_ticks = self
            .project
            .tempo
            .seconds_to_tick(audio.duration_seconds())
            .max(MIN_CLIP_LENGTH);

        let asset_id = self.assets.register(audio);
        let outcome = self.apply_command(Command::AddAudioClip {
            track_id,
            name,
            asset_id,
            start: start_tick,
            length: duration_ticks,
        });
        if let CommandOutcome::CreatedClip(clip_id) = outcome {
            self.selected_clip = Some(clip_id);
            true
        } else {
            self.prune_unreferenced_assets();
            false
        }
    }

    pub fn handle_char_key(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        cursor: Option<(f32, f32)>,
        timeline_bounds: Option<Rect>,
        logical_w: f32,
    ) -> bool {
        let cmd_mod = modifiers.command();
        let action = if cmd_mod && key.eq_ignore_ascii_case("z") {
            Some(if modifiers.shift {
                AppAction::Redo
            } else {
                AppAction::Undo
            })
        } else if cmd_mod && modifiers.shift && key.eq_ignore_ascii_case("r") {
            Some(AppAction::StartBounce)
        } else if cmd_mod && key.eq_ignore_ascii_case("d") {
            Some(AppAction::DuplicateSelectedClip)
        } else if cmd_mod && key.eq_ignore_ascii_case("e") {
            Some(AppAction::SplitSelectedClipAtMarker)
        } else if cmd_mod && key.eq_ignore_ascii_case("l") {
            Some(AppAction::ToggleOrLoopSelection)
        } else {
            let (timeline_x, timeline_w) = timeline_bounds.map(|r| (r.x, r.w)).unwrap_or((
                self.viewport.header_width,
                (logical_w - self.viewport.header_width).max(1.0),
            ));
            let cursor_x = cursor
                .map(|(x, _)| x)
                .unwrap_or(timeline_x + timeline_w * 0.5);

            match key {
                "=" | "+" => Some(AppAction::ZoomAt {
                    cursor_x,
                    timeline_x,
                    factor: 1.2,
                }),
                "-" => Some(AppAction::ZoomAt {
                    cursor_x,
                    timeline_x,
                    factor: 1.0 / 1.2,
                }),
                "0" => Some(AppAction::ResetViewport),
                _ => None,
            }
        };
        action.is_some_and(|a| self.perform(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn undo_delete_restores_clip_and_selection() {
        let mut app = AppState::demo_offline();
        let clip_id = app.project().clips[0].id;
        app.selected_clip = Some(clip_id);

        assert!(app.perform(AppAction::DeleteSelectedClip));
        assert_eq!(app.selected_clip, None);
        assert!(app.project().clip(clip_id).is_none());

        assert!(app.perform(AppAction::Undo));
        assert_eq!(app.selected_clip, Some(clip_id));
        assert!(app.project().clip(clip_id).is_some());
    }

    #[test]
    fn undo_imported_audio_retains_asset_for_redo_and_prunes_on_new_edit() {
        let mut app = AppState::demo_offline();
        let audio = Arc::new(AudioData {
            sample_rate: 48_000,
            channels: vec![vec![0.25; 4800]],
            mono_mix: vec![0.25; 4800],
        });

        assert!(app.insert_decoded_audio("drop.wav".to_string(), audio, None, None));
        let added_clip = app.selected_clip.expect("new clip selected");
        let asset_id = app.project().clip(added_clip).unwrap().asset_id.unwrap();
        assert!(app.project().references_asset(asset_id));
        assert!(app.assets().get(asset_id).is_some());

        // Undoing removes the clip from the active project while keeping the asset ready for Redo.
        assert!(app.perform(AppAction::Undo));
        assert!(app.project().clip(added_clip).is_none());
        assert!(!app.project().references_asset(asset_id));
        assert!(app.assets().get(asset_id).is_some());

        // Making a new edit clears Redo and prunes the now-unreachable asset from AssetStore.
        assert!(app.perform(AppAction::ApplyCommand(Command::SetTempo(130.0))));
        assert!(app.assets().get(asset_id).is_none());
    }

    #[test]
    fn bpm_scroll_after_undo_immediately_prunes_unreachable_asset_and_expiry_eviction_prunes() {
        let mut app = AppState::demo_offline();
        let audio = Arc::new(AudioData {
            sample_rate: 48_000,
            channels: vec![vec![0.25; 4800]],
            mono_mix: vec![0.25; 4800],
        });

        assert!(app.insert_decoded_audio("scroll.wav".to_string(), audio.clone(), None, None));
        let added_clip = app.selected_clip.expect("new clip selected");
        let asset_id = app.project().clip(added_clip).unwrap().asset_id.unwrap();

        // Undo keeps asset alive for Redo.
        assert!(app.perform(AppAction::Undo));
        assert!(app.assets().get(asset_id).is_some());

        // Coalesced BPM scroll invalidates Redo immediately and prunes the unreachable asset.
        assert!(app.perform(AppAction::ScrollTempo(125.0)));
        assert!(app.assets().get(asset_id).is_none());
        assert!(!app.perform(AppAction::Redo));

        // Second scenario: an imported clip is deleted and pushed to the oldest slot of undo history,
        // then evicted when a coalesced BPM scroll commits via `commit_session` (idle path).
        app.commit_session();
        assert!(app.insert_decoded_audio("evict.wav".to_string(), audio, None, None));
        let clip2 = app.selected_clip.unwrap();
        let asset2 = app.project().clip(clip2).unwrap().asset_id.unwrap();
        assert!(app.perform(AppAction::DeleteSelectedClip));
        assert!(app.assets().get(asset2).is_some());

        // Push 99 more standalone edits so the snapshot holding `asset2` sits at `undo_stack[0]`.
        for i in 0..99 {
            let bpm = 90.0 + (i % 50) as f64;
            assert!(app.perform(AppAction::ApplyCommand(Command::SetTempo(bpm))));
        }
        assert!(app.assets().get(asset2).is_some());

        // First BPM scroll tick pushes directly onto `undo_stack`, evicting `undo_stack[0]`
        // and immediately pruning `asset2` without waiting for a timeout.
        assert!(app.perform(AppAction::ScrollTempo(141.0)));
        assert!(app.assets().get(asset2).is_none());
    }

    #[test]
    fn deleting_imported_clip_unreferences_asset_and_undo_restores_it() {
        let mut app = AppState::demo_offline();
        let audio = Arc::new(AudioData {
            sample_rate: 48_000,
            channels: vec![vec![0.25; 4800]],
            mono_mix: vec![0.25; 4800],
        });
        assert!(app.insert_decoded_audio("temp.wav".to_string(), audio, None, None));
        let clip_id = app.selected_clip.unwrap();
        let asset_id = app.project().clip(clip_id).unwrap().asset_id.unwrap();

        assert!(app.perform(AppAction::DeleteSelectedClip));
        assert!(!app.project().references_asset(asset_id));
        // Asset stays cached in AssetStore while reachable via Undo.
        assert!(app.assets().get(asset_id).is_some());

        // Undo restores the clip cleanly with its asset still ready.
        assert!(app.perform(AppAction::Undo));
        assert!(app.project().references_asset(asset_id));
        assert!(app.assets().get(asset_id).is_some());
    }

    fn wait_for_poll_event(app: &mut AppState) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if app.poll_jobs() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn queued_audio_import_shows_beacon_then_commits_clip_on_decode() {
        let mut app = AppState::demo_offline();
        let initial_clips = app.project().clips.len();

        let tmp_wav = std::env::temp_dir().join(format!(
            "tempo-bg-import-test-{}.wav",
            std::process::id()
        ));
        let snapshot =
            tempo_core::ArrangementSnapshot::from_project(app.project(), app.assets(), 48_000);
        tempo_core::bounce_snapshot_to_wav(&snapshot, 0, 4800, &tmp_wav, None)
            .expect("write test wav");

        let woken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let woken_clone = Arc::clone(&woken);
        app.configure_background_jobs(Arc::new(move || {
            woken_clone.store(true, std::sync::atomic::Ordering::Release);
        }));

        assert!(app.perform(AppAction::ImportAudio {
            path: tmp_wav.clone(),
            cursor: None,
            timeline_bounds: None,
        }));
        assert_eq!(app.pending_imports(), 1);
        // No fake clip mutates Project before decode completes; a Loading beacon overlay is shown.
        assert_eq!(app.project().clips.len(), initial_clips);
        assert!(matches!(
            app.import_overlays().as_slice(),
            [ImportOverlay {
                visual: ImportVisual::Loading { .. },
                ..
            }]
        ));

        assert!(wait_for_poll_event(&mut app));
        let _ = std::fs::remove_file(&tmp_wav);

        assert!(woken.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(app.pending_imports(), 0);
        assert!(app.import_overlays().is_empty());
        assert_eq!(app.project().clips.len(), initial_clips + 1);
        let clip_id = app.selected_clip.expect("decoded clip selected on commit");
        let asset_id = app.project().clip(clip_id).unwrap().asset_id.unwrap();
        assert!(app.assets().get(asset_id).is_some());
        assert_eq!(app.take_pending_gpu_uploads().len(), 1);

        // Undoing the import removes the clip cleanly; Redo restores it with asset intact.
        assert!(app.perform(AppAction::Undo));
        assert_eq!(app.project().clips.len(), initial_clips);
        assert!(!app.project().references_asset(asset_id));

        assert!(app.perform(AppAction::Redo));
        assert!(app.project().references_asset(asset_id));
        assert!(app.assets().get(asset_id).is_some());
    }

    #[test]
    fn finder_hover_preloads_into_live_ghost_and_drops_instantly() {
        let mut app = AppState::demo_offline();
        let initial_clips = app.project().clips.len();
        let timeline = Rect::new(200.0, 80.0, 900.0, 600.0);

        let tmp_wav = std::env::temp_dir().join(format!(
            "tempo-hover-ghost-test-{}.wav",
            std::process::id()
        ));
        let snapshot =
            tempo_core::ArrangementSnapshot::from_project(app.project(), app.assets(), 48_000);
        tempo_core::bounce_snapshot_to_wav(&snapshot, 0, 24_000, &tmp_wav, None)
            .expect("write test wav");

        // Drag enters over track 0 -> accepted with a Loading beacon, zero clips mutated.
        assert_eq!(
            app.on_drag_hover(tmp_wav.clone(), (320.0, 110.0), Some(timeline)),
            (true, true)
        );
        assert_eq!(app.project().clips.len(), initial_clips);
        assert!(matches!(
            app.import_overlays().as_slice(),
            [ImportOverlay {
                visual: ImportVisual::Loading { .. },
                ..
            }]
        ));

        // Background decode finishes while still hovering -> swaps to live GhostClip with waveform.
        assert!(wait_for_poll_event(&mut app));
        let _ = std::fs::remove_file(&tmp_wav);
        let ghost_asset_id = match app.import_overlays().as_slice() {
            [ImportOverlay {
                visual: ImportVisual::GhostClip { asset_id, audio },
                ..
            }] => {
                assert_eq!(audio.frame_count(), 24_000);
                *asset_id
            }
            _ => panic!("expected live GhostClip overlay after hover decode"),
        };
        assert!(app.retains_waveform_asset(ghost_asset_id));

        // Dropping commits immediately on the drop frame, reusing the exact same AudioAssetId.
        assert!(app.perform(AppAction::ImportAudio {
            path: tmp_wav,
            cursor: Some((320.0, 110.0)),
            timeline_bounds: Some(timeline),
        }));
        assert_eq!(app.pending_imports(), 0);
        assert!(app.import_overlays().is_empty());
        let clip_id = app.selected_clip.expect("dropped clip selected");
        assert_eq!(
            app.project().clip(clip_id).unwrap().asset_id,
            Some(ghost_asset_id)
        );
    }

    #[test]
    fn mid_drag_decoded_import_waits_for_session_end_and_keeps_undo_separate() {
        let mut app = AppState::demo_offline();
        let tmp_wav = std::env::temp_dir().join(format!(
            "tempo-bg-import-mid-drag-{}.wav",
            std::process::id()
        ));
        let snapshot =
            tempo_core::ArrangementSnapshot::from_project(app.project(), app.assets(), 48_000);
        tempo_core::bounce_snapshot_to_wav(&snapshot, 0, 48_000, &tmp_wav, None)
            .expect("write test wav");

        // Fast-flick drop pins a loading beacon at (track 0, Tick::ZERO).
        assert!(app.perform(AppAction::ImportAudio {
            path: tmp_wav.clone(),
            cursor: None,
            timeline_bounds: None,
        }));

        // Start dragging another clip (kick_b) while decode is in flight.
        let track0 = app.project().tracks[0].id;
        let kick_b = app
            .project()
            .clips
            .iter()
            .find(|c| c.name == "kick_b.wav")
            .unwrap()
            .id;
        app.selected_clip = Some(kick_b);
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: kick_b,
            grab_beat: 8.0,
            orig_start: Tick::from_beats(8.0),
            kind: DragKind::Move {
                alt_duplicate_pending: false,
            },
        }));
        app.apply_session_command(Command::MoveClip {
            clip_id: kick_b,
            track_id: track0,
            start: Tick::from_beats(12.0),
        });

        // Decode completes mid-drag -> stays as Ready GhostClip overlay without hijacking the drag.
        assert!(wait_for_poll_event(&mut app));
        let _ = std::fs::remove_file(&tmp_wav);
        assert!(app.is_in_session());
        assert_eq!(app.selected_clip, Some(kick_b));
        assert!(matches!(
            app.import_overlays().as_slice(),
            [ImportOverlay {
                visual: ImportVisual::GhostClip { .. },
                ..
            }]
        ));

        // Releasing the drag commits the drag AND flushes the decoded import cleanly as its own undo step.
        app.commit_session();
        assert!(app.import_overlays().is_empty());
        let imported_clip = app.selected_clip.expect("imported clip committed after drag");
        assert_ne!(imported_clip, kick_b);

        // First Undo removes only the imported clip; kick_b stays at beat 12.
        assert!(app.perform(AppAction::Undo));
        assert!(app.project().clip(imported_clip).is_none());
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(12.0));

        // Second Undo reverts the kick_b drag back to beat 8.
        assert!(app.perform(AppAction::Undo));
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
    }

    #[test]
    fn non_audio_hover_and_drop_show_error_marker_without_polluting_project() {
        let mut app = AppState::demo_offline();
        let initial_clips = app.project().clips.len();
        let timeline = Rect::new(200.0, 80.0, 900.0, 600.0);
        let bad_file = std::env::temp_dir().join(format!(
            "tempo-not-audio-{}.txt",
            std::process::id()
        ));
        std::fs::write(&bad_file, b"definitely not audio").unwrap();

        // Hover starts background validation without blocking main thread.
        assert_eq!(
            app.on_drag_hover(bad_file.clone(), (320.0, 110.0), Some(timeline)),
            (true, true)
        );
        assert!(wait_for_poll_event(&mut app));
        let _ = std::fs::remove_file(&bad_file);

        // Once decoded as invalid, hover rejects drops and flips marker to Failed.
        assert_eq!(
            app.on_drag_hover(bad_file.clone(), (320.0, 110.0), Some(timeline)),
            (false, false)
        );
        assert!(matches!(
            app.import_overlays().as_slice(),
            [ImportOverlay {
                visual: ImportVisual::Failed {
                    reason: "Unsupported",
                    transient: false,
                    ..
                },
                ..
            }]
        ));
        assert_eq!(app.project().clips.len(), initial_clips);

        // Exiting drag clears the hover error marker cleanly.
        assert!(app.on_drag_exit());
        assert!(app.import_overlays().is_empty());

        // Fast-flick drop of a missing/corrupt file shows a transient Unreadable marker and leaves undo empty.
        assert!(app.perform(AppAction::ImportAudio {
            path: PathBuf::from("/nonexistent/tempo-corrupt-drop.wav"),
            cursor: None,
            timeline_bounds: None,
        }));
        assert!(wait_for_poll_event(&mut app));
        assert!(matches!(
            app.import_overlays().as_slice(),
            [ImportOverlay {
                visual: ImportVisual::Failed {
                    reason: "Unreadable",
                    transient: true,
                    ..
                },
                ..
            }]
        ));
        assert_eq!(app.project().clips.len(), initial_clips);
        assert!(!app.perform(AppAction::Undo));
    }

    #[test]
    fn cancel_session_flushes_ready_imports_cleanly() {
        let mut app = AppState::demo_offline();
        let initial_clips = app.project().clips.len();
        let tmp_wav = std::env::temp_dir().join(format!(
            "tempo-cancel-session-import-{}.wav",
            std::process::id()
        ));
        let snapshot =
            tempo_core::ArrangementSnapshot::from_project(app.project(), app.assets(), 48_000);
        tempo_core::bounce_snapshot_to_wav(&snapshot, 0, 12_000, &tmp_wav, None)
            .expect("write test wav");

        assert!(app.perform(AppAction::ImportAudio {
            path: tmp_wav.clone(),
            cursor: None,
            timeline_bounds: None,
        }));
        let kick_b = app.project().clips[1].id;
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: kick_b,
            grab_beat: 8.0,
            orig_start: Tick::from_beats(8.0),
            kind: DragKind::Move {
                alt_duplicate_pending: false,
            },
        }));
        assert!(wait_for_poll_event(&mut app));
        let _ = std::fs::remove_file(&tmp_wav);

        // Cancelling the drag (Esc) still commits the queued decoded import cleanly.
        assert!(app.cancel_session());
        assert!(app.import_overlays().is_empty());
        assert_eq!(app.project().clips.len(), initial_clips + 1);
    }

    #[test]
    fn drop_outside_timeline_or_below_last_track_is_rejected() {
        let app = AppState::demo_offline();
        let timeline = Rect::new(200.0, 80.0, 900.0, 900.0);

        // Over track header column (left of timeline) -> rejected.
        assert!(!app.can_accept_audio_drop((80.0, 140.0), Some(timeline)));
        // Over top transport bar / ruler (above timeline) -> rejected.
        assert!(!app.can_accept_audio_drop((400.0, 30.0), Some(timeline)));
        // Below the last track (10 tracks * 64px = 640px, so y = 80 + 700 is empty overscroll) -> rejected.
        assert!(!app.can_accept_audio_drop((320.0, 780.0), Some(timeline)));
        // Valid track row inside timeline -> accepted.
        assert!(app.can_accept_audio_drop((320.0, 120.0), Some(timeline)));
    }

    #[test]
    fn interactive_session_gates_all_idle_actions_and_esc_rolls_back_cleanly() {
        let mut app = AppState::demo_offline();
        let track0 = app.project().tracks[0].id;
        let kick_a = app.project().clips[0].id; // [0, 8)
        let kick_b = app.project().clips[1].id; // [8, 16)
        let timeline = Rect::new(200.0, 80.0, 900.0, 600.0);

        app.selected_clip = Some(kick_a);
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: kick_a,
            grab_beat: 0.0,
            orig_start: Tick::ZERO,
            kind: DragKind::Move {
                alt_duplicate_pending: false,
            },
        }));
        app.apply_session_command(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(4.0),
        });

        // Mid-session: all RequiresIdle actions (Undo, Redo, Cmd+D, Delete, BPM scroll, Bounce,
        // and audio drop hover) are uniformly gated through the single dispatch check.
        assert!(!app.perform(AppAction::Undo));
        assert!(!app.perform(AppAction::Redo));
        assert!(!app.perform(AppAction::DuplicateSelectedClip));
        assert!(!app.perform(AppAction::DeleteSelectedClip));
        assert!(!app.perform(AppAction::ScrollTempo(140.0)));
        assert!(!app.perform(AppAction::StartBounce));
        assert!(!app.can_accept_audio_drop((320.0, 120.0), Some(timeline)));
        assert!(app.is_in_session());

        // Subsequent drag moves still coalesce into the same session (not flooding undo).
        app.apply_session_command(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(6.0),
        });

        // Esc cancels and rolls back kick_a to Tick::ZERO with nothing added to undo/redo.
        assert!(app.cancel_session());
        assert!(!app.is_in_session());
        assert!(app.can_accept_audio_drop((320.0, 120.0), Some(timeline)));
        assert_eq!(app.project().clip(kick_a).unwrap().start, Tick::ZERO);
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert!(!app.perform(AppAction::Undo));
        assert!(!app.perform(AppAction::Redo));
    }

    #[test]
    fn bpm_scroll_auto_commits_before_unrelated_delete() {
        let mut app = AppState::demo_offline();
        let kick_a = app.project().clips[0].id;
        app.selected_clip = Some(kick_a);

        assert!(app.perform(AppAction::ScrollTempo(122.0)));
        assert!(app.perform(AppAction::ScrollTempo(124.0)));
        assert!(app.perform(AppAction::DeleteSelectedClip));

        // First Undo restores only the deleted clip (BPM stays 124).
        assert!(app.perform(AppAction::Undo));
        assert!(app.project().clip(kick_a).is_some());
        assert!((app.project().tempo.bpm - 124.0).abs() < 1e-6);

        // Second Undo restores the coalesced BPM scroll back to 120.
        assert!(app.perform(AppAction::Undo));
        assert!((app.project().tempo.bpm - 120.0).abs() < 1e-6);
    }

    #[test]
    fn drag_over_and_back_is_non_destructive_and_release_punches_in_one_undo() {
        let mut app = AppState::demo_offline();
        // Track 0 has kick_a [0, 8) and kick_b [8, 16).
        let track0 = app.project().tracks[0].id;
        let kick_a = app.project().clips[0].id;
        let kick_b = app.project().clips[1].id;
        let initial_clips = app.project().clips.len();

        // Start drag of kick_a over kick_b, verify kick_b is intact mid-drag, then return to start.
        app.selected_clip = Some(kick_a);
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: kick_a,
            grab_beat: 0.0,
            orig_start: Tick::ZERO,
            kind: DragKind::Move {
                alt_duplicate_pending: false,
            },
        }));
        app.apply_session_command(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(10.0),
        });
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));

        // Drag back to original spot and release: kick_b was never cut.
        app.apply_session_command(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::ZERO,
        });
        app.commit_session();
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clips.len(), initial_clips);

        // Now drag kick_a [0, 8) onto [4, 12) and release: kick_b [8, 16) trims to [12, 16).
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: kick_a,
            grab_beat: 0.0,
            orig_start: Tick::ZERO,
            kind: DragKind::Move {
                alt_duplicate_pending: false,
            },
        }));
        app.apply_session_command(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(4.0),
        });
        app.commit_session();

        let b_cut = app.project().clip(kick_b).unwrap();
        assert_eq!(b_cut.start, Tick::from_beats(12.0));
        assert_eq!(b_cut.length, Tick::from_beats(4.0));
        assert_eq!(b_cut.source_offset_samples, 96_000);

        // One Undo reverts both the move and the overlap cut.
        assert!(app.perform(AppAction::Undo));
        assert_eq!(app.project().clip(kick_a).unwrap().start, Tick::ZERO);
        let b_restored = app.project().clip(kick_b).unwrap();
        assert_eq!(b_restored.start, Tick::from_beats(8.0));
        assert_eq!(b_restored.length, Tick::from_beats(8.0));
        assert_eq!(b_restored.source_offset_samples, 0);

        // One Redo reapplies both.
        assert!(app.perform(AppAction::Redo));
        assert_eq!(app.project().clip(kick_a).unwrap().start, Tick::from_beats(4.0));
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(12.0));
    }

    #[test]
    fn alt_drag_duplicate_keeps_original_intact_and_cmd_d_punches_in_one_undo() {
        let mut app = AppState::demo_offline();
        let track0 = app.project().tracks[0].id;
        let kick_a = app.project().clips[0].id; // [0, 8)
        let kick_b = app.project().clips[1].id; // [8, 16)
        let kick_drop = app.project().clips[2].id; // [16, 24)

        // Alt-drag duplicate starts at orig_start (0) without deleting kick_a mid-drag, then moves to [12, 20).
        app.selected_clip = Some(kick_a);
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: kick_a,
            grab_beat: 0.0,
            orig_start: Tick::ZERO,
            kind: DragKind::Move {
                alt_duplicate_pending: true,
            },
        }));
        let CommandOutcome::CreatedClip(dup_id) =
            app.apply_session_command(Command::DuplicateClip {
                clip_id: kick_a,
                track_id: track0,
                start: Tick::ZERO,
            })
        else {
            panic!("expected CreatedClip");
        };
        assert!(app.project().clip(kick_a).is_some());
        app.update_clip_drag(ClipDrag {
            clip_id: dup_id,
            grab_beat: 0.0,
            orig_start: Tick::ZERO,
            kind: DragKind::Move {
                alt_duplicate_pending: false,
            },
        });
        app.selected_clip = Some(dup_id);
        app.apply_session_command(Command::MoveClip {
            clip_id: dup_id,
            track_id: track0,
            start: Tick::from_beats(12.0),
        });
        app.commit_session();

        // kick_a intact at [0, 8), kick_b trimmed to [8, 12), kick_drop trimmed to [20, 24).
        assert_eq!(app.project().clip(kick_a).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(4.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().start, Tick::from_beats(20.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().length, Tick::from_beats(4.0));

        // Single Undo removes dup_id and restores both kick_b and kick_drop.
        assert!(app.perform(AppAction::Undo));
        assert!(app.project().clip(dup_id).is_none());
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().start, Tick::from_beats(16.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().length, Tick::from_beats(8.0));

        // Cmd+D on kick_a [0, 8) creates a duplicate at [8, 16), deleting kick_b in one undo step.
        app.selected_clip = Some(kick_a);
        assert!(app.perform(AppAction::DuplicateSelectedClip));
        let cmd_d_id = app.selected_clip.unwrap();
        assert_ne!(cmd_d_id, kick_a);
        assert!(app.project().clip(kick_b).is_none());

        assert!(app.perform(AppAction::Undo));
        assert!(app.project().clip(cmd_d_id).is_none());
        assert!(app.project().clip(kick_b).is_some());
        assert_eq!(app.selected_clip, Some(kick_a));
    }

    #[test]
    fn trim_right_over_neighbor_resolves_on_release_and_undoes_cleanly() {
        let mut app = AppState::demo_offline();
        let kick_a = app.project().clips[0].id; // [0, 8)
        let kick_b = app.project().clips[1].id; // [8, 16)

        app.selected_clip = Some(kick_a);
        app.begin_session(SessionKind::Clip(ClipDrag {
            clip_id: kick_a,
            grab_beat: 8.0,
            orig_start: Tick::ZERO,
            kind: DragKind::TrimRight {
                orig_length: Tick::from_beats(8.0),
            },
        }));
        app.apply_session_command(Command::TrimClipRight {
            clip_id: kick_a,
            new_length: Tick::from_beats(12.0),
        });
        // Mid-drag: kick_b is untouched.
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));

        // Release: kick_b is trimmed to [12, 16).
        app.commit_session();
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(12.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(4.0));

        // Single Undo restores both clips.
        assert!(app.perform(AppAction::Undo));
        assert_eq!(app.project().clip(kick_a).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));
    }
}
