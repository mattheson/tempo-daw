use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tempo_engine::{
    ArrangementSnapshot, AudioHost, BounceReport, MeterReading, Telemetry, bounce_snapshot_to_wav,
    default_bounce_range, linear_to_db,
};
use tempo_model::{
    AudioData, AudioSync, ClipId, Command, CommandOutcome, DEFAULT_SAMPLE_RATE, MIN_CLIP_LENGTH,
    Project, Tick,
};

use crate::transport::MeterBallistics;
use crate::ui::{Modifiers, Rect};
use crate::viewport::Viewport;

const MAX_UNDO_HISTORY: usize = 100;
const BOUNCE_FEEDBACK_SECS: f32 = 3.0;

#[derive(Clone)]
struct UndoEntry {
    project: Project,
    selected_clip: Option<ClipId>,
}

#[derive(Default)]
struct UndoHistory {
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    in_undo_gesture: bool,
    pending_gesture_entry: Option<UndoEntry>,
}

impl UndoHistory {
    fn begin_gesture(&mut self) {
        self.finish_gesture();
        self.in_undo_gesture = true;
    }

    fn finish_gesture(&mut self) {
        self.in_undo_gesture = false;
        if let Some(entry) = self.pending_gesture_entry.take() {
            self.push(entry);
        }
    }

    fn should_capture(&self, undoable: bool) -> bool {
        undoable && (!self.in_undo_gesture || self.pending_gesture_entry.is_none())
    }

    fn record_pre_edit(&mut self, entry: UndoEntry) {
        if self.in_undo_gesture {
            self.pending_gesture_entry.get_or_insert(entry);
        } else {
            self.push(entry);
        }
    }

    fn push(&mut self, entry: UndoEntry) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(entry);
        self.redo_stack.clear();
    }

    fn undo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        let prev = self.undo_stack.pop()?;
        self.redo_stack.push(capture());
        Some(prev)
    }

    fn redo(&mut self, capture: impl FnOnce() -> UndoEntry) -> Option<UndoEntry> {
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(capture());
        Some(next)
    }
}

/// UI status for background offline `.wav` exports.
#[derive(Clone, Debug)]
pub enum BounceStatus {
    Idle,
    Running,
    Finished { at: Instant },
    Failed { at: Instant },
}

struct BounceJob {
    status: BounceStatus,
    rx: Option<Receiver<Result<BounceReport, String>>>,
}

impl BounceJob {
    fn new() -> Self {
        Self {
            status: BounceStatus::Idle,
            rx: None,
        }
    }

    /// Launch an offline 24-bit stereo `.wav` bounce on a background thread using `AudioRenderer`.
    fn start(&mut self, project: &Project, sample_rate: u32) -> bool {
        if matches!(self.status, BounceStatus::Running) {
            return false;
        }
        let Some((start, end)) = default_bounce_range(project) else {
            eprintln!("bounce skipped: nothing to export");
            self.status = BounceStatus::Failed { at: Instant::now() };
            return true;
        };

        let start_sample = project.tempo.tick_to_samples(start, sample_rate);
        let end_sample = project.tempo.tick_to_samples(end, sample_rate);
        let snapshot = ArrangementSnapshot::from_project(project, sample_rate);

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let out_path = PathBuf::from("exports").join(format!("tempo-bounce-{ts}.wav"));

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.status = BounceStatus::Running;

        std::thread::spawn(move || {
            let result = bounce_snapshot_to_wav(&snapshot, start_sample, end_sample, &out_path);
            let _ = tx.send(result);
        });
        true
    }

    /// Drain a finished export and expire the transient SAVED/ERR indicator.
    fn poll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.rx {
            if let Ok(result) = rx.try_recv() {
                self.rx = None;
                match result {
                    Ok(report) => {
                        let peak_db = linear_to_db(report.peak_linear).max(-120.0);
                        eprintln!(
                            "exported {} ({:.2}s, {} Hz 24-bit stereo, peak {:.1} dBFS)",
                            report.path.display(),
                            report.duration_seconds(),
                            report.sample_rate,
                            peak_db,
                        );
                        self.status = BounceStatus::Finished { at: now };
                    }
                    Err(err) => {
                        eprintln!("bounce failed: {err}");
                        self.status = BounceStatus::Failed { at: now };
                    }
                }
                changed = true;
            }
        }
        match self.status {
            BounceStatus::Finished { at } | BounceStatus::Failed { at }
                if now.duration_since(at).as_secs_f32() >= BOUNCE_FEEDBACK_SECS =>
            {
                self.status = BounceStatus::Idle;
                changed = true;
            }
            _ => {}
        }
        changed
    }

    fn status(&self) -> &BounceStatus {
        &self.status
    }

    fn is_active(&self) -> bool {
        !matches!(self.status, BounceStatus::Idle)
    }
}

struct MeterBank {
    track_meters: Vec<MeterBallistics>,
    master_meter: MeterBallistics,
    master_clipped: bool,
    last_tick: Instant,
}

impl MeterBank {
    fn new(track_count: usize) -> Self {
        Self {
            track_meters: vec![MeterBallistics::default(); track_count],
            master_meter: MeterBallistics::default(),
            master_clipped: false,
            last_tick: Instant::now(),
        }
    }

    fn dt_since(&mut self, now: Instant) -> f32 {
        let dt_sec = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        dt_sec
    }

    fn resize(&mut self, track_count: usize) {
        if self.track_meters.len() != track_count {
            self.track_meters
                .resize(track_count, MeterBallistics::default());
        }
    }

    /// Update track/master ballistics from the audio thread's latest atomic readings.
    fn update_from_telemetry(
        &mut self,
        telemetry: &Telemetry,
        track_count: usize,
        dt_sec: f32,
    ) -> bool {
        self.resize(track_count);
        for (idx, meter) in self.track_meters.iter_mut().enumerate() {
            meter.update(telemetry.take_track_meter(idx), dt_sec);
        }
        self.master_meter
            .update(telemetry.take_master_meter(), dt_sec);
        if telemetry.take_clipped() {
            self.master_clipped = true;
            return true;
        }
        false
    }

    fn update_silent(&mut self, track_count: usize, dt_sec: f32) {
        self.resize(track_count);
        for meter in &mut self.track_meters {
            meter.update(MeterReading::default(), dt_sec);
        }
        self.master_meter.update(MeterReading::default(), dt_sec);
    }

    fn track(&self, track_idx: usize) -> MeterBallistics {
        self.track_meters
            .get(track_idx)
            .copied()
            .unwrap_or_default()
    }

    fn master(&self) -> MeterBallistics {
        self.master_meter
    }

    fn master_clipped(&self) -> bool {
        self.master_clipped
    }

    fn clear_master_clip(&mut self) {
        self.master_clipped = false;
    }

    fn is_active(&self) -> bool {
        self.master_meter.is_active() || self.track_meters.iter().any(MeterBallistics::is_active)
    }
}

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
    pub viewport: Viewport,
    pub selected_clip: Option<ClipId>,
    meters: MeterBank,
    cursor: SessionCursor,
    audio: Option<AudioHost>,
    audio_dirty: bool,
    undo: UndoHistory,
    bounce: BounceJob,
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
        let project = Project::demo();
        let track_count = project.tracks.len();
        let audio = if start_audio {
            match AudioHost::start(&project) {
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
            viewport: Viewport::new(),
            selected_clip: None,
            meters: MeterBank::new(track_count),
            cursor: SessionCursor::default(),
            audio,
            audio_dirty: false,
            undo: UndoHistory::default(),
            bounce: BounceJob::new(),
            active_drag: None,
        }
    }

    /// Read-only view of the project; all mutations flow through `apply(Command)`.
    pub fn project(&self) -> &Project {
        &self.project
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

    /// Begin a continuous drag gesture so all intermediate edits coalesce into one undo step.
    pub fn begin_undo_gesture(&mut self) {
        self.undo.begin_gesture();
    }

    fn capture_undo_entry(&self) -> UndoEntry {
        UndoEntry {
            project: self.project.clone(),
            selected_clip: self.selected_clip,
        }
    }

    /// Apply a `Command` to the project and schedule lock-free audio engine synchronization.
    pub fn apply(&mut self, cmd: Command) -> CommandOutcome {
        let effects = cmd.effects();
        let pre_edit = if self.undo.should_capture(effects.undoable) {
            Some(self.capture_undo_entry())
        } else {
            None
        };

        let outcome = self.project.apply(cmd);
        if outcome != CommandOutcome::NoOp {
            if let Some(entry) = pre_edit {
                self.undo.record_pre_edit(entry);
            }
            match effects.audio_sync {
                AudioSync::None => {}
                AudioSync::Snapshot => {
                    self.audio_dirty = true;
                }
                AudioSync::SnapshotAndSeek => {
                    self.audio_dirty = true;
                    self.sync_audio_playhead();
                }
            }
        }
        outcome
    }

    pub fn undo(&mut self) -> bool {
        self.undo.finish_gesture();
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
        self.undo.finish_gesture();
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
        let prev_bpm = self.project.tempo.bpm;

        self.project = entry.project;
        self.selected_clip = entry.selected_clip;
        self.active_drag = None;
        self.audio_dirty = true;

        if (self.project.tempo.bpm - prev_bpm).abs() > 1e-6 {
            self.sync_audio_playhead();
        }
    }

    fn set_playhead(&mut self, tick: Tick) {
        let clamped = tick.max(Tick::ZERO);
        if clamped != self.cursor.playhead {
            self.cursor.playhead = clamped;
            self.sync_audio_playhead();
        }
    }

    fn sync_audio_playhead(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            audio.seek_tick(self.cursor.playhead, &self.project.tempo);
        }
    }

    pub fn start_bounce(&mut self) -> bool {
        let sample_rate = self
            .audio
            .as_ref()
            .map(|a| a.sample_rate())
            .unwrap_or(DEFAULT_SAMPLE_RATE);
        let Self {
            project, bounce, ..
        } = self;
        bounce.start(project, sample_rate)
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
        self.meters.is_active() || self.bounce.is_active()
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
        self.active_drag = None;
        self.undo.finish_gesture();
    }

    pub fn toggle_loop(&mut self) -> bool {
        self.apply(Command::ToggleLoop) != CommandOutcome::NoOp
    }

    /// Loop the selected clip if one is selected (and not already looped); otherwise toggle loop.
    pub fn toggle_or_loop_selection(&mut self) -> bool {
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
        self.flush_audio_sync();
        if self.is_playing() {
            self.stop_to_insert_marker();
            false
        } else {
            let start = self.cursor.insert_marker;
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

    /// Resume playback from where it last stopped, or stop if already playing.
    pub fn continue_from_pause(&mut self) -> bool {
        self.flush_audio_sync();
        if self.is_playing() {
            self.stop_to_insert_marker();
            false
        } else {
            let start = self.cursor.paused_playhead;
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

    /// Push any pending project edits to the audio thread and reclaim dropped snapshots.
    pub fn flush_audio_sync(&mut self) {
        let Some(audio) = self.audio.as_mut() else {
            self.audio_dirty = false;
            return;
        };
        if self.audio_dirty {
            if audio.sync_project(&self.project) {
                self.audio_dirty = false;
            }
        } else {
            audio.drain_drops();
        }
    }

    /// Pull 120 Hz interpolated playhead, atomic meters, and background bounce status.
    pub fn sync_from_audio(&mut self) -> bool {
        let now = Instant::now();
        let dt_sec = self.meters.dt_since(now);

        let mut changed = self.bounce.poll(now);

        let track_count = self.project.tracks.len();
        let Some(audio) = self.audio.as_mut() else {
            self.meters.update_silent(track_count, dt_sec);
            return changed;
        };

        if audio.is_playing() {
            let next = audio.playhead_tick(&self.project.tempo, &self.project.loop_region);
            if next != self.cursor.playhead {
                self.cursor.playhead = next;
                changed = true;
            }
        }

        let telemetry = audio.telemetry();
        if self
            .meters
            .update_from_telemetry(telemetry, track_count, dt_sec)
        {
            changed = true;
        }
        changed || self.is_animating()
    }

    pub fn on_resize(&mut self, timeline_h: f32) {
        self.viewport
            .clamp_scroll(self.project.tracks.len(), timeline_h.max(0.0));
    }

    pub fn delete_selected_clip(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip.take() else {
            return false;
        };
        self.clear_clip_drag();
        self.apply(Command::DeleteClip(clip_id)) != CommandOutcome::NoOp
    }

    pub fn duplicate_selected_clip(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip else {
            return false;
        };
        let Some(clip) = self.project.clip(clip_id) else {
            return false;
        };
        let track_id = clip.track_id;
        let next_start = clip.end();
        if let CommandOutcome::CreatedClip(new_id) = self.apply(Command::DuplicateClip {
            clip_id,
            track_id,
            start: next_start,
        }) {
            self.selected_clip = Some(new_id);
            true
        } else {
            false
        }
    }

    /// Split the selected clip at `insert_marker`, selecting the newly created right half.
    pub fn split_selected_clip_at_marker(&mut self) -> bool {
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

    pub fn drop_audio_file(
        &mut self,
        path: &Path,
        cursor: Option<(f32, f32)>,
        timeline_bounds: Option<Rect>,
    ) -> bool {
        let audio = match AudioData::decode_file(path) {
            Ok(data) => Arc::new(data),
            Err(err) => {
                eprintln!("failed to load audio file: {err}");
                return false;
            }
        };

        if self.project.tracks.is_empty() {
            return false;
        }

        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audio")
            .to_string();
        let duration_ticks = self
            .project
            .tempo
            .seconds_to_tick(audio.duration_seconds())
            .max(MIN_CLIP_LENGTH);
        let asset_id = self.project.register_asset(audio);

        let (track_idx, start_tick) = match (cursor, timeline_bounds) {
            (Some((cx, cy)), Some(tb)) if tb.contains(cx, cy) => {
                let row = self
                    .viewport
                    .track_row_at_y(cy, tb.y, self.project.tracks.len())
                    .unwrap_or(0);
                let beat = self.viewport.x_to_beat(cx, tb.x);
                (row, self.viewport.snap_tick(beat, false))
            }
            _ => (0, self.cursor.playhead),
        };

        let track_id = self.project.tracks[track_idx].id;
        if let CommandOutcome::CreatedClip(clip_id) = self.apply(Command::AddAudioClip {
            track_id,
            name,
            asset_id,
            start: start_tick,
            length: duration_ticks,
        }) {
            self.selected_clip = Some(clip_id);
            true
        } else {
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
        let cmd_mod = modifiers.super_key || modifiers.ctrl;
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
