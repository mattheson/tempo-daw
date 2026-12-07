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
            ruler_height: 28.0,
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

    /// Screen-space logical X coordinate for a musical beat, given `origin_x`.
    pub fn beat_to_x(&self, beat: f64, origin_x: f32) -> f32 {
        origin_x + self.beat_to_local_x(beat)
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
        let end = start + (timeline_w.max(1.0) as f64 / self.px_per_beat as f64);
        (start, end)
    }

    fn max_scroll_y(&self, num_tracks: usize, timeline_h: f32) -> f32 {
        let content_h = num_tracks as f32 * self.track_height + Self::BOTTOM_OVERSCROLL_PX;
        (content_h - timeline_h.max(0.0)).max(0.0)
    }

    /// Pan horizontally and vertically by deltas in logical pixels.
    pub fn pan(&mut self, dx_px: f32, dy_px: f32, num_tracks: usize, timeline_h: f32) {
        if dx_px.is_finite() {
            self.scroll_x_beats =
                (self.scroll_x_beats - (dx_px as f64 / self.px_per_beat as f64)).max(0.0);
        }
        if dy_px.is_finite() {
            let max_scroll_y = self.max_scroll_y(num_tracks, timeline_h);
            self.scroll_y_px = (self.scroll_y_px - dy_px).clamp(0.0, max_scroll_y);
        }
    }

    /// Pan horizontally without disturbing vertical scroll (used by the top beat ruler).
    pub fn pan_horizontal(&mut self, dx_px: f32) {
        if dx_px.is_finite() {
            self.scroll_x_beats =
                (self.scroll_x_beats - (dx_px as f64 / self.px_per_beat as f64)).max(0.0);
        }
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

    /// Map a timeline-space Y coordinate to a track row index only when strictly inside `[0, num_tracks)`.
    pub fn strict_track_row_at_y(
        &self,
        y: f32,
        timeline_origin_y: f32,
        num_tracks: usize,
    ) -> Option<usize> {
        if num_tracks == 0 {
            return None;
        }
        let row = ((y - timeline_origin_y + self.scroll_y_px) / self.track_height).floor() as isize;
        if row >= 0 && (row as usize) < num_tracks {
            Some(row as usize)
        } else {
            None
        }
    }

    /// Snap a musical beat to the active adaptive grid unless `bypass` is held.
    pub fn snap_tick(&self, beat: f64, bypass: bool) -> tempo_core::Tick {
        let raw = tempo_core::Tick::from_beats(beat.max(0.0));
        if bypass {
            raw
        } else {
            let step =
                tempo_core::Tick::from_beats(GridLevels::for_zoom(self.px_per_beat).snap_beats());
            raw.snap_to(step)
        }
    }

    /// Zoom horizontally by `factor` while keeping the beat under `cursor_x` pinned.
    pub fn zoom_at(&mut self, cursor_x: f32, timeline_origin_x: f32, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 || !cursor_x.is_finite() {
            return;
        }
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
    /// Minimum pixel spacing for a subdivision to become active for snapping (`alpha >= 0.25`).
    const SUB_ACTIVE_PX: f32 = 16.5;

    pub fn for_zoom(px_per_beat: f32) -> Self {
        let px_per_beat = if px_per_beat.is_finite() {
            px_per_beat.max(Viewport::MIN_PX_PER_BEAT)
        } else {
            Viewport::MIN_PX_PER_BEAT
        };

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

        // Pick the finest subdivision already past the snap visibility threshold so zooming in
        // never replaces a visible coarser grid with an invisible finer one.
        let sub_step = if major_bars == 1.0 {
            let candidates = [0.125, 0.25, 0.5];
            let mut active_choice = None;
            let mut fading_choice = None;
            for step in candidates {
                let px = step as f32 * px_per_beat;
                if px >= Self::SUB_ACTIVE_PX {
                    let alpha = ((px - 12.0) / 18.0).clamp(0.0, 1.0);
                    active_choice = Some((step, alpha));
                    break;
                } else if px >= 12.0 && fading_choice.is_none() {
                    let alpha = ((px - 12.0) / 18.0).clamp(0.0, 1.0);
                    fading_choice = Some((step, alpha));
                }
            }
            active_choice.or(fading_choice)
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
        } else if beats <= 4.01 {
            "1 bar"
        } else {
            "Multi-bar"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_resolution_is_monotonic_across_zoom_range() {
        let mut prev_snap = f64::INFINITY;
        for px in 4..=480 {
            let levels = GridLevels::for_zoom(px as f32);
            let snap = levels.snap_beats();
            assert!(
                snap <= prev_snap,
                "snap regressed at px_per_beat={px}: prev={prev_snap}, now={snap}"
            );
            prev_snap = snap;
        }
        // Default zoom (48 px/beat) snaps to 1/8 note rather than regressing to 1/4.
        assert_eq!(GridLevels::for_zoom(48.0).snap_beats(), 0.5);
        assert_eq!(GridLevels::for_zoom(48.0).snap_label(), "1/8");
    }

    #[test]
    fn zoom_and_grid_guard_non_finite_and_non_positive_inputs() {
        let mut vp = Viewport::new();
        let before = (vp.px_per_beat, vp.scroll_x_beats);
        vp.zoom_at(100.0, 0.0, f32::NAN);
        vp.zoom_at(100.0, 0.0, -2.0);
        vp.zoom_at(100.0, 0.0, 0.0);
        assert_eq!((vp.px_per_beat, vp.scroll_x_beats), before);

        let levels_zero = GridLevels::for_zoom(0.0);
        let levels_neg = GridLevels::for_zoom(-10.0);
        let levels_nan = GridLevels::for_zoom(f32::NAN);
        assert!(levels_zero.major_step >= 4.0);
        assert_eq!(levels_neg.major_step, levels_zero.major_step);
        assert_eq!(levels_nan.major_step, levels_zero.major_step);
    }
}
