/// Camera mapping between musical time (beats) + track rows and timeline-local logical pixels.
pub struct Viewport {
    /// Leftmost visible beat at the left edge of the timeline canvas.
    pub scroll_x_beats: f64,
    /// Vertical scroll offset in logical pixels from the top of track 0.
    pub scroll_y_px: f32,
    /// Horizontal zoom level in logical pixels per quarter-note beat.
    pub px_per_beat: f32,

    /// Layout metrics in logical pixels.
    pub header_width: f32,
    pub ruler_height: f32,
    pub track_height: f32,
}

impl Viewport {
    pub const MIN_PX_PER_BEAT: f32 = 4.0;
    pub const MAX_PX_PER_BEAT: f32 = 480.0;
    pub const BEATS_PER_BAR: f64 = 4.0;
    const BOTTOM_OVERSCROLL_PX: f32 = 120.0;

    pub fn new() -> Self {
        Self {
            scroll_x_beats: 0.0,
            scroll_y_px: 0.0,
            px_per_beat: 48.0,
            header_width: 212.0,
            ruler_height: 36.0,
            track_height: 60.0,
        }
    }

    pub fn reset(&mut self) {
        self.scroll_x_beats = 0.0;
        self.scroll_y_px = 0.0;
        self.px_per_beat = 48.0;
    }

    /// Horizontal offset (logical px) from the left edge of the timeline canvas.
    pub fn beat_to_local_x(&self, beat: f64) -> f32 {
        ((beat - self.scroll_x_beats) * self.px_per_beat as f64) as f32
    }

    /// Convert a screen-space logical X coordinate into a musical beat, given `timeline_origin_x`.
    pub fn x_to_beat(&self, x: f32, timeline_origin_x: f32) -> f64 {
        self.scroll_x_beats + ((x - timeline_origin_x) as f64 / self.px_per_beat as f64)
    }

    /// Vertical offset (logical px) of track `idx` from the top edge of the timeline canvas.
    pub fn track_local_y(&self, idx: usize) -> f32 {
        idx as f32 * self.track_height - self.scroll_y_px
    }

    /// Visible beat range `[start_beat, end_beat]` for a timeline of width `timeline_w`.
    pub fn visible_beats(&self, timeline_w: f32) -> (f64, f64) {
        let start = self.scroll_x_beats.max(0.0);
        let end = self.scroll_x_beats + (timeline_w.max(1.0) as f64 / self.px_per_beat as f64);
        (start, end)
    }

    fn max_scroll_y(&self, num_tracks: usize, timeline_h: f32) -> f32 {
        let content_h = num_tracks as f32 * self.track_height + Self::BOTTOM_OVERSCROLL_PX;
        (content_h - timeline_h.max(0.0)).max(0.0)
    }

    /// Pan horizontally and vertically by deltas in logical pixels.
    pub fn pan(&mut self, dx_px: f32, dy_px: f32, num_tracks: usize, timeline_h: f32) {
        self.scroll_x_beats =
            (self.scroll_x_beats - (dx_px as f64 / self.px_per_beat as f64)).max(0.0);

        let max_scroll_y = self.max_scroll_y(num_tracks, timeline_h);
        self.scroll_y_px = (self.scroll_y_px - dy_px).clamp(0.0, max_scroll_y);
    }

    /// Pan horizontally without disturbing vertical scroll (used by the top beat ruler).
    pub fn pan_horizontal(&mut self, dx_px: f32) {
        self.scroll_x_beats =
            (self.scroll_x_beats - (dx_px as f64 / self.px_per_beat as f64)).max(0.0);
    }

    /// Clamp vertical scroll after window resizes so tracks never float off-screen.
    pub fn clamp_scroll(&mut self, num_tracks: usize, timeline_h: f32) {
        let max_scroll_y = self.max_scroll_y(num_tracks, timeline_h);
        self.scroll_y_px = self.scroll_y_px.clamp(0.0, max_scroll_y);
        self.scroll_x_beats = self.scroll_x_beats.max(0.0);
    }

    /// Map a timeline-space Y coordinate to a clamped track row index.
    pub fn track_row_at_y(&self, y: f32, timeline_origin_y: f32, num_tracks: usize) -> Option<usize> {
        if num_tracks == 0 {
            return None;
        }
        let row = (((y - timeline_origin_y + self.scroll_y_px) / self.track_height).floor() as isize)
            .clamp(0, (num_tracks - 1) as isize) as usize;
        Some(row)
    }

    /// Snap a musical beat to the active adaptive grid unless `bypass` is held.
    pub fn snap_tick(&self, beat: f64, bypass: bool) -> tempo_model::Tick {
        let raw = tempo_model::Tick::from_beats(beat.max(0.0));
        if bypass {
            raw
        } else {
            let step = tempo_model::Tick::from_beats(GridLevels::for_zoom(self.px_per_beat).snap_beats());
            raw.snap_to(step)
        }
    }

    /// Zoom horizontally by `factor` while keeping the beat under `cursor_x` pinned.
    pub fn zoom_at(&mut self, cursor_x: f32, timeline_origin_x: f32, factor: f32) {
        let anchor_x = (cursor_x - timeline_origin_x).max(0.0);
        let beat_under_cursor =
            self.scroll_x_beats + (anchor_x as f64 / self.px_per_beat as f64);

        self.px_per_beat =
            (self.px_per_beat * factor).clamp(Self::MIN_PX_PER_BEAT, Self::MAX_PX_PER_BEAT);

        self.scroll_x_beats =
            (beat_under_cursor - (anchor_x as f64 / self.px_per_beat as f64)).max(0.0);
    }
}

/// Adaptive musical grid cadence chosen from the current horizontal zoom level.
pub struct GridLevels {
    /// Major bar step in beats (4, 8, 16, ...).
    pub major_step: f64,
    /// Secondary beat step in beats (e.g. 1.0 = quarter note), plus smooth fade opacity [0..1].
    pub beat_step: Option<(f64, f32)>,
    /// Finest subdivision step in beats (e.g. 0.5 = 8th, 0.25 = 16th), plus smooth fade opacity [0..1].
    pub sub_step: Option<(f64, f32)>,
}

impl GridLevels {
    pub fn for_zoom(px_per_beat: f32) -> Self {
        let mut major_bars = 1.0;
        while major_bars * Viewport::BEATS_PER_BAR as f32 * px_per_beat < 44.0 {
            major_bars *= 2.0;
        }
        let major_step = major_bars as f64 * Viewport::BEATS_PER_BAR;

        let beat_candidate = if major_bars > 1.0 {
            major_step * 0.5
        } else {
            1.0
        };
        let beat_px = beat_candidate as f32 * px_per_beat;
        let beat_step = if beat_px >= 12.0 {
            let alpha = ((beat_px - 12.0) / 22.0).clamp(0.0, 1.0);
            Some((beat_candidate, alpha))
        } else {
            None
        };

        let sub_step = if major_bars == 1.0 {
            let candidates = [0.125, 0.25, 0.5];
            let mut chosen = None;
            for step in candidates {
                let px = step as f32 * px_per_beat;
                if px >= 12.0 {
                    let alpha = ((px - 12.0) / 18.0).clamp(0.0, 1.0);
                    chosen = Some((step, alpha));
                    break;
                }
            }
            chosen
        } else {
            None
        };

        Self {
            major_step,
            beat_step,
            sub_step,
        }
    }

    /// Finest visible grid division in beats used for snapping clip moves and trims.
    pub fn snap_beats(&self) -> f64 {
        if let Some((step, alpha)) = self.sub_step {
            if alpha >= 0.25 {
                return step;
            }
        }
        if let Some((step, alpha)) = self.beat_step {
            if alpha >= 0.25 {
                return step;
            }
        }
        self.major_step
    }

    /// Short musical label for the active snap resolution.
    pub fn snap_label(&self) -> &'static str {
        let beats = self.snap_beats();
        if beats <= 0.13 {
            "1/32"
        } else if beats <= 0.26 {
            "1/16"
        } else if beats <= 0.51 {
            "1/8"
        } else if beats <= 1.01 {
            "1/4"
        } else if beats <= 2.01 {
            "1/2"
        } else if beats <= 4.01 {
            "1 bar"
        } else {
            "Multi-bar"
        }
    }
}
