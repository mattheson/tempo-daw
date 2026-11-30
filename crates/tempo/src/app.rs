use std::path::Path;
use std::sync::Arc;

use tempo_engine::AudioHost;
use tempo_model::{
    AudioData, ClipId, Command, CommandOutcome, MIN_CLIP_LENGTH, Project, Tick,
};

use crate::ui::Modifiers;
use crate::viewport::{GridLevels, Viewport};

#[derive(Clone, Copy, Debug)]
pub(crate) enum DragKind {
    Move { orig_start: Tick },
    TrimLeft { orig_start: Tick },
    TrimRight { orig_start: Tick, orig_length: Tick },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ClipDrag {
    pub(crate) clip_id: ClipId,
    pub(crate) start_cursor_x: f32,
    pub(crate) kind: DragKind,
}

/// Application state passed mutably into element event handlers.
pub struct AppState {
    pub project: Project,
    pub viewport: Viewport,
    pub selected_clip: Option<ClipId>,
    audio: Option<AudioHost>,
    audio_dirty: bool,
    pub(crate) drag: Option<ClipDrag>,
}

impl AppState {
    pub fn demo() -> Self {
        let mut project = Project::demo();
        // Start playhead at bar 1 so pressing Space immediately plays the 808 clips.
        project.playhead = Tick::ZERO;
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
            audio,
            audio_dirty: false,
            drag: None,
        }
    }

    /// Apply a `Command` to the project and schedule lock-free audio engine synchronization.
    pub fn apply(&mut self, cmd: Command) -> CommandOutcome {
        let is_seek = matches!(cmd, Command::SetPlayhead(_));
        let outcome = self.project.apply(cmd);
        if outcome != CommandOutcome::NoOp {
            if is_seek {
                if let Some(audio) = self.audio.as_mut() {
                    audio.seek_tick(self.project.playhead, &self.project.tempo);
                }
            } else {
                self.audio_dirty = true;
            }
        }
        outcome
    }

    pub fn is_playing(&self) -> bool {
        self.audio.as_ref().is_some_and(|a| a.is_playing())
    }

    pub fn toggle_playback(&mut self) -> bool {
        self.flush_audio_sync();
        if let Some(audio) = self.audio.as_mut() {
            audio.toggle_playback()
        } else {
            false
        }
    }

    pub fn return_to_zero(&mut self) {
        self.apply(Command::SetPlayhead(Tick::ZERO));
    }

    /// Push any pending project edits to the audio thread and reclaim dropped snapshots.
    pub fn flush_audio_sync(&mut self) {
        let Some(audio) = self.audio.as_mut() else {
            self.audio_dirty = false;
            return;
        };
        if self.audio_dirty {
            audio.sync_project(&self.project);
            self.audio_dirty = false;
        } else {
            audio.drain_drops();
        }
    }

    /// Pull the live playhead position from the audio engine while playing.
    pub fn sync_playhead_from_audio(&mut self) -> bool {
        let Some(audio) = self.audio.as_ref() else {
            return false;
        };
        if !audio.is_playing() {
            return false;
        }
        let next = audio.playhead_tick(&self.project.tempo);
        if next != self.project.playhead {
            self.project.playhead = next;
            true
        } else {
            false
        }
    }

    pub fn on_resize(&mut self, logical_h: f32, scale: f32) {
        let timeline_h = (logical_h - self.viewport.ruler_height - 1.0 / scale).max(0.0);
        self.viewport
            .clamp_scroll(self.project.tracks.len(), timeline_h);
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

    pub fn clear_selection(&mut self) -> bool {
        let had = self.selected_clip.is_some();
        self.selected_clip = None;
        had
    }

    pub fn drop_audio_file(&mut self, path: &Path, cursor: Option<(f32, f32)>, scale: f32) -> bool {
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

        let timeline_x = self.viewport.header_width + 1.0 / scale;
        let timeline_y = self.viewport.ruler_height + 1.0 / scale;

        let (track_idx, start_tick) = if let Some((cx, cy)) = cursor {
            if cx >= timeline_x && cy >= timeline_y {
                let row = (((cy - timeline_y + self.viewport.scroll_y_px)
                    / self.viewport.track_height)
                    .floor() as isize)
                    .clamp(0, (self.project.tracks.len() - 1) as isize)
                    as usize;
                let beat = self.viewport.x_to_beat(cx, timeline_x).max(0.0);
                let snap =
                    Tick::from_beats(GridLevels::for_zoom(self.viewport.px_per_beat).snap_beats());
                (row, Tick::from_beats(beat).snap_to(snap))
            } else {
                (0, self.project.playhead)
            }
        } else {
            (0, self.project.playhead)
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
        logical_w: f32,
        scale: f32,
    ) -> bool {
        if (modifiers.super_key || modifiers.ctrl) && key.eq_ignore_ascii_case("d") {
            return self.duplicate_selected_clip();
        }

        let timeline_x = self.viewport.header_width + 1.0 / scale;
        let cursor_x = cursor
            .map(|(x, _)| x)
            .unwrap_or(timeline_x + (logical_w - timeline_x) * 0.5);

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
