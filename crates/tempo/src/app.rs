use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use tempo_engine::{AudioHost, MeterReading};
use tempo_model::{AudioData, ClipId, Command, CommandOutcome, MIN_CLIP_LENGTH, Project, Tick};

use crate::transport::MeterBallistics;
use crate::ui::{Modifiers, Rect};
use crate::viewport::Viewport;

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

/// Application state passed mutably into element event handlers.
pub struct AppState {
    project: Project,
    pub viewport: Viewport,
    pub selected_clip: Option<ClipId>,
    pub track_meters: Vec<MeterBallistics>,
    pub master_meter: MeterBallistics,
    pub master_clipped: bool,
    paused_playhead: Tick,
    last_meter_tick: Instant,
    audio: Option<AudioHost>,
    audio_dirty: bool,
    pub(crate) drag: Option<ClipDrag>,
    pub(crate) loop_drag: Option<LoopDrag>,
}

impl AppState {
    pub fn demo() -> Self {
        let project = Project::demo();
        let track_count = project.tracks.len();
        let audio = match AudioHost::start(&project) {
            Ok(host) => Some(host),
            Err(err) => {
                eprintln!("audio disabled: {err}");
                None
            }
        };
        Self {
            project,
            viewport: Viewport::new(),
            selected_clip: None,
            track_meters: vec![MeterBallistics::default(); track_count],
            master_meter: MeterBallistics::default(),
            master_clipped: false,
            paused_playhead: Tick::ZERO,
            last_meter_tick: Instant::now(),
            audio,
            audio_dirty: false,
            drag: None,
            loop_drag: None,
        }
    }

    /// Read-only view of the project; all mutations flow through `apply(Command)`.
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Apply a `Command` to the project and schedule lock-free audio engine synchronization.
    pub fn apply(&mut self, cmd: Command) -> CommandOutcome {
        let is_seek = matches!(cmd, Command::SetPlayhead(_));
        let is_marker = matches!(cmd, Command::SetInsertMarker(_));
        let is_tempo = matches!(cmd, Command::SetTempo(_));
        let outcome = self.project.apply(cmd);
        if outcome != CommandOutcome::NoOp {
            if is_seek {
                if let Some(audio) = self.audio.as_mut() {
                    audio.seek_tick(self.project.playhead, &self.project.tempo);
                }
            } else if !is_marker {
                self.audio_dirty = true;
                if is_tempo {
                    if let Some(audio) = self.audio.as_mut() {
                        audio.seek_tick(self.project.playhead, &self.project.tempo);
                    }
                }
            }
        }
        outcome
    }

    pub fn is_playing(&self) -> bool {
        self.audio.as_ref().is_some_and(|a| a.is_playing())
    }

    pub fn meters_active(&self) -> bool {
        self.master_meter.is_active() || self.track_meters.iter().any(MeterBallistics::is_active)
    }

    pub fn track_meter(&self, track_idx: usize) -> MeterBallistics {
        self.track_meters.get(track_idx).copied().unwrap_or_default()
    }

    pub fn clear_master_clip(&mut self) {
        self.master_clipped = false;
    }

    pub fn end_drag(&mut self) {
        self.drag = None;
        self.loop_drag = None;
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
        self.apply(Command::SetInsertMarker(clamped));
        if !self.is_playing() {
            self.paused_playhead = clamped;
            self.apply(Command::SetPlayhead(clamped));
        }
    }

    /// Seek directly from the ruler (updates both live playhead and insert marker without auto-playing).
    pub fn seek_ruler(&mut self, tick: Tick) {
        let clamped = tick.max(Tick::ZERO);
        self.paused_playhead = clamped;
        self.apply(Command::SetInsertMarker(clamped));
        self.apply(Command::SetPlayhead(clamped));
    }

    /// Start playback from `insert_marker`, or stop back to `insert_marker` (saving the stop position).
    pub fn toggle_playback(&mut self) -> bool {
        self.flush_audio_sync();
        if self.is_playing() {
            self.stop_to_insert_marker();
            false
        } else {
            let start = self.project.insert_marker;
            self.project.playhead = start;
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
            let start = self.paused_playhead;
            self.project.playhead = start;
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
            self.paused_playhead = current;
            audio.pause();
        }
        // Park visual playhead on the insert marker while letting the audio pause tail decay cleanly.
        self.project.playhead = self.project.insert_marker;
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

    /// Pull 120 Hz interpolated playhead and atomic track/master meters from the audio engine.
    pub fn sync_from_audio(&mut self) -> bool {
        let now = Instant::now();
        let dt_sec = now.duration_since(self.last_meter_tick).as_secs_f32();
        self.last_meter_tick = now;

        if self.track_meters.len() != self.project.tracks.len() {
            self.track_meters
                .resize(self.project.tracks.len(), MeterBallistics::default());
        }

        let Some(audio) = self.audio.as_mut() else {
            for m in &mut self.track_meters {
                m.update(MeterReading::default(), dt_sec);
            }
            self.master_meter.update(MeterReading::default(), dt_sec);
            return false;
        };

        let mut changed = false;
        if audio.is_playing() {
            let next = audio.playhead_tick(&self.project.tempo, &self.project.loop_region);
            if next != self.project.playhead {
                self.project.playhead = next;
                changed = true;
            }
        }

        let telemetry = audio.telemetry();
        for (idx, meter) in self.track_meters.iter_mut().enumerate() {
            meter.update(telemetry.take_track_meter(idx), dt_sec);
        }
        self.master_meter
            .update(telemetry.take_master_meter(), dt_sec);
        if telemetry.take_clipped() {
            self.master_clipped = true;
            changed = true;
        }
        changed || self.meters_active()
    }

    pub fn on_resize(&mut self, timeline_h: f32) {
        self.viewport
            .clamp_scroll(self.project.tracks.len(), timeline_h.max(0.0));
    }

    pub fn delete_selected_clip(&mut self) -> bool {
        let Some(clip_id) = self.selected_clip.take() else {
            return false;
        };
        self.drag = None;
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
        let split_at = self.project.insert_marker;
        if let CommandOutcome::CreatedClip(right_id) = self.apply(Command::SplitClip {
            clip_id,
            split_at,
        }) {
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
            _ => (0, self.project.playhead),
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
        if (modifiers.super_key || modifiers.ctrl) && key.eq_ignore_ascii_case("d") {
            return self.duplicate_selected_clip();
        }
        if (modifiers.super_key || modifiers.ctrl) && key.eq_ignore_ascii_case("e") {
            return self.split_selected_clip_at_marker();
        }
        if (modifiers.super_key || modifiers.ctrl) && key.eq_ignore_ascii_case("l") {
            return self.toggle_or_loop_selection();
        }

        let (timeline_x, timeline_w) = timeline_bounds
            .map(|r| (r.x, r.w))
            .unwrap_or((self.viewport.header_width, (logical_w - self.viewport.header_width).max(1.0)));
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
