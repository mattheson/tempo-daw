mod bounce;
mod meters;
mod undo;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tempo_engine::AudioHost;
use tempo_model::{
    AssetStore, AudioAssetId, AudioData, AudioSync, ClipId, Command, CommandOutcome,
    DEFAULT_SAMPLE_RATE, MIN_CLIP_LENGTH, Project, Tick, TrackId,
};

use crate::jobs::{DecodedAudioAsset, JobEvent, JobRunner, WakeFn};
use crate::ui::{Modifiers, Rect};
use crate::viewport::Viewport;
use crate::waveform::{GpuWaveformAsset, WaveformBuilder};

pub use bounce::BounceStatus;
pub use meters::MeterBallistics;
use bounce::BounceJob;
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
    Move {
        orig_start: Tick,
        alt_duplicate_pending: bool,
    },
    TrimLeft {
        orig_start: Tick,
        orig_source_offset: u64,
    },
    TrimRight {
        orig_start: Tick,
        orig_length: Tick,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ClipDrag {
    pub(crate) clip_id: ClipId,
    pub(crate) grab_beat: f64,
    pub(crate) kind: DragKind,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum LoopDragKind {
    Move { orig_start: Tick, orig_end: Tick },
    ResizeLeft { orig_start: Tick, orig_end: Tick },
    ResizeRight { orig_start: Tick, orig_end: Tick },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopDrag {
    pub(crate) grab_beat: f64,
    pub(crate) kind: LoopDragKind,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ActiveDrag {
    Clip(ClipDrag),
    Loop(LoopDrag),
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
    jobs: JobRunner,
    active_drag: Option<ActiveDrag>,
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
            jobs: JobRunner::new(),
            active_drag: None,
        }
    }

    /// Attach the platform UI wake callback and optional GPU waveform builder for background workers.
    pub fn configure_background_jobs(
        &mut self,
        waker: WakeFn,
        waveform_builder: Option<WaveformBuilder>,
    ) {
        self.jobs.configure(waker, waveform_builder);
    }

    pub fn pending_imports(&self) -> usize {
        self.jobs.pending_imports()
    }

    /// Read-only view of the pure document state; all mutations flow through `apply(Command)`.
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Read-only view of the non-undoable audio media pool.
    pub fn assets(&self) -> &AssetStore {
        &self.assets
    }

    /// Drop any media assets no longer referenced by either the live project or undo/redo history.
    fn prune_unreferenced_assets(&mut self) {
        let project = &self.project;
        let undo = &self.undo;
        self.assets
            .retain(|id| project.references_asset(id) || undo.references_asset(id));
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

    /// True while a modal interactive drag transaction (clip, loop brace, gain, BPM) is open.
    pub fn is_interactive_editing(&self) -> bool {
        self.undo.is_interactive() || self.active_drag.is_some()
    }

    /// Begin a modal interactive drag transaction so all intermediate edits coalesce into one undo step
    /// and conflicting keyboard edits / undo are gated until release or `Esc` cancel.
    pub fn begin_undo_gesture(&mut self) {
        self.undo.begin_interactive();
    }

    fn capture_undo_entry(&self) -> UndoEntry {
        UndoEntry {
            project: self.project.clone(),
            selected_clip: self.selected_clip,
        }
    }

    /// Apply a `Command` to the project and schedule lock-free audio engine synchronization.
    pub fn apply(&mut self, cmd: Command) -> CommandOutcome {
        self.undo.commit_coalesced();
        self.apply_inner(cmd)
    }

    /// Apply a tempo scroll increment while coalescing rapid trackpad scroll events into one undo entry.
    pub fn apply_tempo_scroll(&mut self, next_bpm: f64) -> CommandOutcome {
        if !self
            .undo
            .continue_coalesced(Instant::now(), SCROLL_UNDO_COALESCE_WINDOW)
        {
            return CommandOutcome::NoOp;
        }
        self.apply_inner(Command::SetTempo(next_bpm))
    }

    fn apply_inner(&mut self, cmd: Command) -> CommandOutcome {
        let effects = cmd.effects();
        let pre_edit = if self.undo.should_capture(effects.undoable) {
            Some(self.capture_undo_entry())
        } else {
            None
        };

        let outcome = self.project.apply(cmd, &self.assets);
        if outcome != CommandOutcome::NoOp {
            if let Some(entry) = pre_edit {
                self.undo.record_pre_edit(entry);
            }
            if self
                .selected_clip
                .is_some_and(|id| self.project.clip(id).is_none())
            {
                self.selected_clip = None;
            }
            self.prune_unreferenced_assets();
            match effects.audio_sync {
                AudioSync::None => {}
                AudioSync::Snapshot => {
                    self.audio_dirty = true;
                }
            }
        }
        outcome
    }

    pub fn undo(&mut self) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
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

    pub fn redo(&mut self) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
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
        self.active_drag = None;
        self.audio_dirty = true;
    }

    fn set_playhead(&mut self, tick: Tick) {
        let clamped = tick.max(Tick::ZERO);
        if clamped != self.cursor.playhead {
            self.cursor.playhead = clamped;
            if let Some(audio) = self.audio.as_mut() {
                audio.seek_tick(clamped, &self.project.tempo);
            }
        }
    }

    pub fn start_bounce(&mut self) -> bool {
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
    /// Asset decode completions hydrate `AssetStore` in one place without mutating clip topology,
    /// selection, or undo history, so they are completely safe even mid-drag.
    pub fn poll_jobs(
        &mut self,
        mut on_gpu_waveform: impl FnMut(AudioAssetId, GpuWaveformAsset),
    ) -> bool {
        let now = Instant::now();
        let mut changed = false;
        while let Some(event) = self.jobs.try_recv() {
            changed = true;
            match event {
                JobEvent::BounceFinished(result) => {
                    self.bounce.on_finished(result, now);
                }
                JobEvent::AssetDecoded {
                    asset_id,
                    name,
                    expand_unknown_duration,
                    result,
                } => match result {
                    Ok(DecodedAudioAsset {
                        audio,
                        gpu_waveform,
                    }) => {
                        let duration_secs = audio.duration_seconds();
                        if self.assets.hydrate(asset_id, audio) {
                            if expand_unknown_duration {
                                let full_len = self.project.tempo.seconds_to_tick(duration_secs);
                                self.project.expand_clips_to_free_space(asset_id, full_len);
                                self.undo.expand_clips_to_free_space(asset_id, full_len);
                            }
                            if self.project.references_asset(asset_id) {
                                self.audio_dirty = true;
                                if let Some(gpu_asset) = gpu_waveform {
                                    on_gpu_waveform(asset_id, gpu_asset);
                                }
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("failed to load audio file {name}: {err}");
                        if self.assets.remove(asset_id) {
                            if self.project.remove_clips_for_asset(asset_id) {
                                if self
                                    .selected_clip
                                    .is_some_and(|cid| self.project.clip(cid).is_none())
                                {
                                    self.selected_clip = None;
                                }
                                if self
                                    .clip_drag()
                                    .is_some_and(|d| self.project.clip(d.clip_id).is_none())
                                {
                                    self.clear_clip_drag();
                                }
                                self.audio_dirty = true;
                            }
                            self.undo.remove_clips_for_asset(asset_id);
                        }
                    }
                },
            }
        }
        changed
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
        self.meters.is_active() || self.bounce.has_transient_feedback()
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

    pub fn clear_master_clip(&mut self) {
        if let Some(audio) = &self.audio {
            let _ = audio.telemetry().take_clipped();
        }
        self.meters.clear_master_clip();
    }

    pub(crate) fn clip_drag(&self) -> Option<ClipDrag> {
        match self.active_drag {
            Some(ActiveDrag::Clip(drag)) => Some(drag),
            _ => None,
        }
    }

    pub(crate) fn set_clip_drag(&mut self, drag: ClipDrag) {
        self.active_drag = Some(ActiveDrag::Clip(drag));
    }

    pub(crate) fn clear_clip_drag(&mut self) {
        if matches!(self.active_drag, Some(ActiveDrag::Clip(_))) {
            self.active_drag = None;
        }
    }

    pub(crate) fn loop_drag(&self) -> Option<LoopDrag> {
        match self.active_drag {
            Some(ActiveDrag::Loop(drag)) => Some(drag),
            _ => None,
        }
    }

    pub(crate) fn set_loop_drag(&mut self, drag: LoopDrag) {
        self.active_drag = Some(ActiveDrag::Loop(drag));
    }

    pub fn end_drag(&mut self) {
        let ended_clip = match self.active_drag.take() {
            Some(ActiveDrag::Clip(drag)) => Some(drag.clip_id),
            _ => None,
        };
        if let Some(clip_id) = ended_clip {
            self.apply_inner(Command::ResolveClipOverlaps(clip_id));
        }
        self.undo.commit_transaction();
    }

    /// Abort an in-flight interactive drag transaction (e.g. on `Esc`), rolling back to the
    /// pre-drag snapshot without polluting undo or redo history.
    pub fn cancel_drag(&mut self) -> bool {
        let had = self.is_interactive_editing();
        self.active_drag = None;
        if let Some(pre_edit) = self.undo.cancel_interactive() {
            self.restore_undo_entry(pre_edit);
            self.prune_unreferenced_assets();
            return true;
        }
        had
    }

    pub fn toggle_loop(&mut self) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
        self.apply(Command::ToggleLoop) != CommandOutcome::NoOp
    }

    /// Loop the selected clip if one is selected (and not already looped); otherwise toggle loop.
    pub fn toggle_or_loop_selection(&mut self) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
        if let Some(clip) = self.selected_clip.and_then(|id| self.project.clip(id)) {
            let start = clip.start;
            let end = clip.end();
            let already_looping_clip = self.project.loop_region.enabled
                && self.project.loop_region.start == start
                && self.project.loop_region.end == end;
            if !already_looping_clip {
                return self.apply(Command::SetLoopRegion {
                    start,
                    end,
                    enabled: Some(true),
                }) != CommandOutcome::NoOp;
            }
        }
        self.toggle_loop()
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

    /// Start playback from `insert_marker`, or stop back to `insert_marker` (saving the stop position).
    pub fn toggle_playback(&mut self) -> bool {
        self.toggle_playback_from(self.cursor.insert_marker)
    }

    /// Resume playback from where it last stopped, or stop if already playing.
    pub fn continue_from_pause(&mut self) -> bool {
        self.toggle_playback_from(self.cursor.paused_playhead)
    }

    fn toggle_playback_from(&mut self, start: Tick) -> bool {
        self.flush_audio_sync();
        if self.is_playing() {
            self.stop_to_insert_marker();
            false
        } else {
            self.cursor.playhead = start;
            if let Some(audio) = self.audio.as_mut() {
                audio.seek_tick(start, &self.project.tempo);
                audio.play();
                audio.is_playing()
            } else {
                false
            }
        }
    }

    fn stop_to_insert_marker(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            let current = audio.playhead_tick(&self.project.tempo, &self.project.loop_region);
            self.cursor.paused_playhead = current;
            audio.pause();
        }
        // Park visual playhead on the insert marker while letting the audio pause tail decay cleanly.
        self.cursor.playhead = self.cursor.insert_marker;
    }

    pub fn return_to_zero(&mut self) {
        self.seek_ruler(Tick::ZERO);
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
        self.undo.expire_coalesced(now, SCROLL_UNDO_COALESCE_WINDOW);

        let dt_sec = self.meters.dt_since(now);
        let _ = self.bounce.expire_feedback(now);

        let track_count = self.project.tracks.len();
        let Some(audio) = self.audio.as_mut() else {
            self.meters.update_silent(track_count, dt_sec);
            return;
        };

        if audio.is_playing() {
            self.cursor.playhead =
                audio.playhead_tick(&self.project.tempo, &self.project.loop_region);
        }

        let telemetry = audio.telemetry();
        self.meters
            .update_from_telemetry(telemetry, track_count, dt_sec);
    }

    pub fn on_resize(&mut self, timeline_h: f32) {
        self.viewport
            .clamp_scroll(self.project.tracks.len(), timeline_h.max(0.0));
    }

    pub fn delete_selected_clip(&mut self) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        // Apply before clearing selection so the captured undo entry preserves `selected_clip`.
        let deleted = self.apply(Command::DeleteClip(clip_id)) != CommandOutcome::NoOp;
        if deleted {
            self.selected_clip = None;
            self.clear_clip_drag();
        }
        deleted
    }

    pub fn duplicate_selected_clip(&mut self) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        let Some(clip) = self.project.clip(clip_id) else {
            return false;
        };
        let track_id = clip.track_id;
        let next_start = clip.end();
        self.undo.commit_coalesced();
        let pre_edit = self.capture_undo_entry();
        if let CommandOutcome::CreatedClip(new_id) = self.project.apply(
            Command::DuplicateClip {
                clip_id,
                track_id,
                start: next_start,
            },
            &self.assets,
        ) {
            self.project
                .apply(Command::ResolveClipOverlaps(new_id), &self.assets);
            self.undo.push(pre_edit);
            self.selected_clip = Some(new_id);
            self.audio_dirty = true;
            self.prune_unreferenced_assets();
            true
        } else {
            false
        }
    }

    /// Split the selected clip at `insert_marker`, selecting the newly created right half.
    pub fn split_selected_clip_at_marker(&mut self) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        let split_at = self.cursor.insert_marker;
        if let CommandOutcome::CreatedClip(right_id) =
            self.apply(Command::SplitClip { clip_id, split_at })
        {
            self.selected_clip = Some(right_id);
            true
        } else {
            false
        }
    }

    pub fn clear_selection(&mut self) -> bool {
        let had = self.selected_clip.is_some();
        self.selected_clip = None;
        had
    }

    /// True when `pos` lies over a valid track row inside `timeline_bounds`.
    pub fn can_accept_audio_drop(&self, pos: (f32, f32), timeline_bounds: Option<Rect>) -> bool {
        timeline_bounds
            .and_then(|tb| self.resolve_timeline_drop_target(pos, tb))
            .is_some()
    }

    /// Probe an audio file header, insert its placeholder clip immediately (resolving overlaps
    /// and capturing one clean undo step), and queue background PCM decode + GPU mipmap build.
    pub fn queue_audio_import(
        &mut self,
        path: PathBuf,
        cursor: Option<(f32, f32)>,
        timeline_bounds: Option<Rect>,
    ) -> bool {
        if self.is_interactive_editing() {
            return false;
        }
        let Some((track_id, start_tick)) = self.resolve_import_target(cursor, timeline_bounds)
        else {
            return false;
        };
        let probed_duration = match AudioData::probe_duration(&path) {
            Ok(dur) => dur,
            Err(err) => {
                eprintln!("failed to load audio file: {err}");
                return false;
            }
        };
        let duration_ticks = probed_duration
            .map(|secs| self.project.tempo.seconds_to_tick(secs))
            .unwrap_or(Tick::from_beats(4.0))
            .max(MIN_CLIP_LENGTH);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audio")
            .to_string();

        let asset_id = self.assets.register_loading();
        let outcome = self.apply(Command::AddAudioClip {
            track_id,
            name: name.clone(),
            asset_id,
            start: start_tick,
            length: duration_ticks,
        });
        if let CommandOutcome::CreatedClip(clip_id) = outcome {
            self.selected_clip = Some(clip_id);
            self.jobs.submit_asset_decode(
                path,
                name,
                asset_id,
                probed_duration.is_none(),
            );
            true
        } else {
            self.assets.remove(asset_id);
            false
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
            .track_row_at_y(cy, tb.y, self.project.tracks.len())?;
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
        let outcome = self.apply(Command::AddAudioClip {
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
            self.assets.remove(asset_id);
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
        if cmd_mod && key.eq_ignore_ascii_case("z") {
            return if modifiers.shift {
                self.redo()
            } else {
                self.undo()
            };
        }
        if cmd_mod && modifiers.shift && key.eq_ignore_ascii_case("r") {
            return self.start_bounce();
        }
        if cmd_mod && key.eq_ignore_ascii_case("d") {
            return self.duplicate_selected_clip();
        }
        if cmd_mod && key.eq_ignore_ascii_case("e") {
            return self.split_selected_clip_at_marker();
        }
        if cmd_mod && key.eq_ignore_ascii_case("l") {
            return self.toggle_or_loop_selection();
        }

        let (timeline_x, timeline_w) = timeline_bounds.map(|r| (r.x, r.w)).unwrap_or((
            self.viewport.header_width,
            (logical_w - self.viewport.header_width).max(1.0),
        ));
        let cursor_x = cursor
            .map(|(x, _)| x)
            .unwrap_or(timeline_x + timeline_w * 0.5);

        match key {
            "=" | "+" => {
                self.viewport.zoom_at(cursor_x, timeline_x, 1.2);
                true
            }
            "-" => {
                self.viewport.zoom_at(cursor_x, timeline_x, 1.0 / 1.2);
                true
            }
            "0" => {
                self.viewport.reset();
                true
            }
            _ => false,
        }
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

        assert!(app.delete_selected_clip());
        assert_eq!(app.selected_clip, None);
        assert!(app.project().clip(clip_id).is_none());

        assert!(app.undo());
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
        assert!(app.undo());
        assert!(app.project().clip(added_clip).is_none());
        assert!(!app.project().references_asset(asset_id));
        assert!(app.assets().get(asset_id).is_some());

        // Making a new edit clears Redo and prunes the now-unreachable asset from AssetStore.
        app.apply(Command::SetTempo(130.0));
        assert!(!app.assets().contains(asset_id));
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

        assert!(app.delete_selected_clip());
        assert!(!app.project().references_asset(asset_id));
        // Asset stays cached in AssetStore while reachable via Undo.
        assert!(app.assets().get(asset_id).is_some());

        // Undo restores the clip cleanly with its asset still ready.
        assert!(app.undo());
        assert!(app.project().references_asset(asset_id));
        assert!(app.assets().get(asset_id).is_some());
    }

    #[test]
    fn queued_audio_import_decodes_on_worker_and_inserts_clip() {
        let mut app = AppState::demo_offline();
        let initial_clips = app.project().clips.len();

        // Bounce the demo project to a temporary WAV so we decode a real file via Symphonia.
        let tmp_wav = std::env::temp_dir().join(format!(
            "tempo-bg-import-test-{}.wav",
            std::process::id()
        ));
        let snapshot =
            tempo_engine::ArrangementSnapshot::from_project(app.project(), app.assets(), 48_000);
        tempo_engine::bounce_snapshot_to_wav(&snapshot, 0, 4800, &tmp_wav)
            .expect("write test wav");

        let woken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let woken_clone = Arc::clone(&woken);
        app.configure_background_jobs(
            Arc::new(move || {
                woken_clone.store(true, std::sync::atomic::Ordering::Release);
            }),
            None,
        );

        assert!(app.queue_audio_import(tmp_wav.clone(), None, None));
        assert_eq!(app.pending_imports(), 1);
        // Placeholder clip is inserted immediately on drop while PCM decodes in background.
        assert_eq!(app.project().clips.len(), initial_clips + 1);
        let clip_id = app.selected_clip.expect("imported clip selected immediately");
        let asset_id = app.project().clip(clip_id).unwrap().asset_id.unwrap();
        assert!(app.assets().is_loading(asset_id));
        assert!(app.assets().get(asset_id).is_none());

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut hydrated = false;
        while !hydrated && Instant::now() < deadline {
            if app.poll_jobs(|_, _| {}) {
                hydrated = true;
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let _ = std::fs::remove_file(&tmp_wav);

        assert!(hydrated);
        assert!(woken.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(app.pending_imports(), 0);
        assert_eq!(app.project().clips.len(), initial_clips + 1);
        assert!(!app.assets().is_loading(asset_id));
        assert!(app.assets().get(asset_id).is_some());

        // Undoing the background import removes the clip from the active project cleanly.
        assert!(app.undo());
        assert_eq!(app.project().clips.len(), initial_clips);
        assert!(!app.project().references_asset(asset_id));

        // Redo restores the already-hydrated clip seamlessly from AssetStore.
        assert!(app.redo());
        assert!(app.project().references_asset(asset_id));
        assert!(app.assets().get(asset_id).is_some());
    }

    #[test]
    fn async_hydration_mid_drag_does_not_delete_dragged_clip_or_hijack_undo() {
        let mut app = AppState::demo_offline();
        let tmp_wav = std::env::temp_dir().join(format!(
            "tempo-bg-hydration-drag-{}.wav",
            std::process::id()
        ));
        let snapshot =
            tempo_engine::ArrangementSnapshot::from_project(app.project(), app.assets(), 48_000);
        tempo_engine::bounce_snapshot_to_wav(&snapshot, 0, 48_000, &tmp_wav)
            .expect("write test wav");

        // Drop at (track 0, Tick::ZERO), creating placeholder immediately.
        assert!(app.queue_audio_import(tmp_wav.clone(), None, None));
        let imported_clip = app.selected_clip.unwrap();
        let imported_asset = app.project().clip(imported_clip).unwrap().asset_id.unwrap();

        // Start dragging another clip (kick_b) over the placeholder clip while decode is in flight.
        let track0 = app.project().tracks[0].id;
        let kick_b = app
            .project()
            .clips
            .iter()
            .find(|c| c.name == "kick_b.wav")
            .unwrap()
            .id;
        app.selected_clip = Some(kick_b);
        app.begin_undo_gesture();
        app.set_clip_drag(ClipDrag {
            clip_id: kick_b,
            grab_beat: 8.0,
            kind: DragKind::Move {
                orig_start: Tick::from_beats(8.0),
                alt_duplicate_pending: false,
            },
        });
        app.apply(Command::MoveClip {
            clip_id: kick_b,
            track_id: track0,
            start: Tick::ZERO,
        });

        // Wait for background decode to hydrate mid-drag.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut hydrated = false;
        while !hydrated && Instant::now() < deadline {
            if app.poll_jobs(|_, _| {}) {
                hydrated = true;
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let _ = std::fs::remove_file(&tmp_wav);

        assert!(hydrated);
        // Dragged clip is still alive, still selected, and imported asset is now ready.
        assert!(app.project().clip(kick_b).is_some());
        assert_eq!(app.selected_clip, Some(kick_b));
        assert!(app.assets().get(imported_asset).is_some());

        // Move dragged clip back to bar 3 (beats 8..16) and release: placeholder stays intact & hydrated!
        app.apply(Command::MoveClip {
            clip_id: kick_b,
            track_id: track0,
            start: Tick::from_beats(8.0),
        });
        app.end_drag();
        assert!(app.project().clip(imported_clip).is_some());
        assert!(app.assets().get(imported_asset).is_some());

        // Undoing the drag leaves the hydrated imported clip intact (did NOT collapse into drag undo).
        assert!(app.undo());
        assert!(app.project().clip(imported_clip).is_some());
        assert!(app.assets().get(imported_asset).is_some());
    }

    #[test]
    fn non_audio_drop_is_rejected_synchronously_without_creating_placeholder() {
        let mut app = AppState::demo_offline();
        let initial_clips = app.project().clips.len();
        let bad_file = std::env::temp_dir().join(format!(
            "tempo-not-audio-{}.txt",
            std::process::id()
        ));
        std::fs::write(&bad_file, b"definitely not audio").unwrap();

        assert!(!app.queue_audio_import(bad_file.clone(), None, None));
        let _ = std::fs::remove_file(&bad_file);

        assert_eq!(app.pending_imports(), 0);
        assert_eq!(app.project().clips.len(), initial_clips);
    }

    #[test]
    fn drop_outside_timeline_or_below_last_track_is_rejected() {
        let app = AppState::demo_offline();
        let timeline = Rect::new(200.0, 80.0, 900.0, 600.0);

        // Over track header column (left of timeline) -> rejected.
        assert!(!app.can_accept_audio_drop((80.0, 140.0), Some(timeline)));
        // Over top transport bar / ruler (above timeline) -> rejected.
        assert!(!app.can_accept_audio_drop((400.0, 30.0), Some(timeline)));
        // Valid track row inside timeline -> accepted.
        assert!(app.can_accept_audio_drop((320.0, 120.0), Some(timeline)));
    }

    #[test]
    fn interactive_drag_gates_undo_and_shortcuts_and_esc_rolls_back_cleanly() {
        let mut app = AppState::demo_offline();
        let track0 = app.project().tracks[0].id;
        let kick_a = app.project().clips[0].id; // [0, 8)
        let kick_b = app.project().clips[1].id; // [8, 16)

        app.selected_clip = Some(kick_a);
        app.begin_undo_gesture();
        app.set_clip_drag(ClipDrag {
            clip_id: kick_a,
            grab_beat: 0.0,
            kind: DragKind::Move {
                orig_start: Tick::ZERO,
                alt_duplicate_pending: false,
            },
        });
        app.apply(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(4.0),
        });

        // Mid-drag: Undo, Redo, Cmd+D, Delete, and BPM scroll are all gated.
        assert!(!app.undo());
        assert!(!app.redo());
        assert!(!app.duplicate_selected_clip());
        assert!(!app.delete_selected_clip());
        assert_eq!(app.apply_tempo_scroll(140.0), CommandOutcome::NoOp);
        assert!(app.is_interactive_editing());

        // Subsequent drag moves still coalesce into the same transaction (not flooding undo).
        app.apply(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(6.0),
        });

        // Esc cancels and rolls back kick_a to Tick::ZERO with nothing added to undo/redo.
        assert!(app.cancel_drag());
        assert!(!app.is_interactive_editing());
        assert_eq!(app.project().clip(kick_a).unwrap().start, Tick::ZERO);
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert!(!app.undo());
        assert!(!app.redo());
    }

    #[test]
    fn bpm_scroll_auto_commits_before_unrelated_delete() {
        let mut app = AppState::demo_offline();
        let kick_a = app.project().clips[0].id;
        app.selected_clip = Some(kick_a);

        assert_ne!(app.apply_tempo_scroll(122.0), CommandOutcome::NoOp);
        assert_ne!(app.apply_tempo_scroll(124.0), CommandOutcome::NoOp);
        assert!(app.delete_selected_clip());

        // First Undo restores only the deleted clip (BPM stays 124).
        assert!(app.undo());
        assert!(app.project().clip(kick_a).is_some());
        assert!((app.project().tempo.bpm - 124.0).abs() < 1e-6);

        // Second Undo restores the coalesced BPM scroll back to 120.
        assert!(app.undo());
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
        app.begin_undo_gesture();
        app.set_clip_drag(ClipDrag {
            clip_id: kick_a,
            grab_beat: 0.0,
            kind: DragKind::Move {
                orig_start: Tick::ZERO,
                alt_duplicate_pending: false,
            },
        });
        app.apply(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(10.0),
        });
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));

        // Drag back to original spot and release: kick_b was never cut.
        app.apply(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::ZERO,
        });
        app.end_drag();
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clips.len(), initial_clips);

        // Now drag kick_a [0, 8) onto [4, 12) and release: kick_b [8, 16) trims to [12, 16).
        app.begin_undo_gesture();
        app.set_clip_drag(ClipDrag {
            clip_id: kick_a,
            grab_beat: 0.0,
            kind: DragKind::Move {
                orig_start: Tick::ZERO,
                alt_duplicate_pending: false,
            },
        });
        app.apply(Command::MoveClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::from_beats(4.0),
        });
        app.end_drag();

        let b_cut = app.project().clip(kick_b).unwrap();
        assert_eq!(b_cut.start, Tick::from_beats(12.0));
        assert_eq!(b_cut.length, Tick::from_beats(4.0));
        assert_eq!(b_cut.source_offset_samples, 96_000);

        // One Undo reverts both the move and the overlap cut.
        assert!(app.undo());
        assert_eq!(app.project().clip(kick_a).unwrap().start, Tick::ZERO);
        let b_restored = app.project().clip(kick_b).unwrap();
        assert_eq!(b_restored.start, Tick::from_beats(8.0));
        assert_eq!(b_restored.length, Tick::from_beats(8.0));
        assert_eq!(b_restored.source_offset_samples, 0);

        // One Redo reapplies both.
        assert!(app.redo());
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
        app.begin_undo_gesture();
        let CommandOutcome::CreatedClip(dup_id) = app.apply(Command::DuplicateClip {
            clip_id: kick_a,
            track_id: track0,
            start: Tick::ZERO,
        }) else {
            panic!("expected CreatedClip");
        };
        assert!(app.project().clip(kick_a).is_some());
        app.set_clip_drag(ClipDrag {
            clip_id: dup_id,
            grab_beat: 0.0,
            kind: DragKind::Move {
                orig_start: Tick::ZERO,
                alt_duplicate_pending: false,
            },
        });
        app.selected_clip = Some(dup_id);
        app.apply(Command::MoveClip {
            clip_id: dup_id,
            track_id: track0,
            start: Tick::from_beats(12.0),
        });
        app.end_drag();

        // kick_a intact at [0, 8), kick_b trimmed to [8, 12), kick_drop trimmed to [20, 24).
        assert_eq!(app.project().clip(kick_a).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(4.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().start, Tick::from_beats(20.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().length, Tick::from_beats(4.0));

        // Single Undo removes dup_id and restores both kick_b and kick_drop.
        assert!(app.undo());
        assert!(app.project().clip(dup_id).is_none());
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().start, Tick::from_beats(16.0));
        assert_eq!(app.project().clip(kick_drop).unwrap().length, Tick::from_beats(8.0));

        // Cmd+D on kick_a [0, 8) creates a duplicate at [8, 16), deleting kick_b in one undo step.
        app.selected_clip = Some(kick_a);
        assert!(app.duplicate_selected_clip());
        let cmd_d_id = app.selected_clip.unwrap();
        assert_ne!(cmd_d_id, kick_a);
        assert!(app.project().clip(kick_b).is_none());

        assert!(app.undo());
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
        app.begin_undo_gesture();
        app.set_clip_drag(ClipDrag {
            clip_id: kick_a,
            grab_beat: 8.0,
            kind: DragKind::TrimRight {
                orig_start: Tick::ZERO,
                orig_length: Tick::from_beats(8.0),
            },
        });
        app.apply(Command::TrimClipRight {
            clip_id: kick_a,
            new_length: Tick::from_beats(12.0),
        });
        // Mid-drag: kick_b is untouched.
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));

        // Release: kick_b is trimmed to [12, 16).
        app.end_drag();
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(12.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(4.0));

        // Single Undo restores both clips.
        assert!(app.undo());
        assert_eq!(app.project().clip(kick_a).unwrap().length, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().start, Tick::from_beats(8.0));
        assert_eq!(app.project().clip(kick_b).unwrap().length, Tick::from_beats(8.0));
    }
}
