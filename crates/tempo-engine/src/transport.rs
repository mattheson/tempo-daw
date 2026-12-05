/// One monotonic time range inside a rendered audio block (loop-wrap safe).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportSlice {
    pub start_sample: u64,
    pub frames: usize,
    pub wrapped_loop: bool,
}

/// Pure transport clock with loop-boundary monotonic slicing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Transport {
    pub playhead_samples: u64,
    /// Render cursor that advances through pause fade-out tails while `playhead_samples` stays parked.
    pub render_pos: u64,
    pub is_playing: bool,
    pub loop_start: u64,
    pub loop_end: u64,
    pub loop_enabled: bool,
}

impl Transport {
    pub fn set_loop(&mut self, start: u64, end: u64, enabled: bool) {
        self.loop_start = start;
        self.loop_end = end;
        self.loop_enabled = enabled && end > start;
    }

    /// Advance up to `max_frames` monotonically without ever crossing `loop_end`.
    /// Returns `(slice, next_pos)` so callers can loop cleanly even when `loop_len < max_frames`.
    pub fn next_slice(&self, start_sample: u64, max_frames: usize) -> (TransportSlice, u64) {
        if max_frames == 0 {
            return (
                TransportSlice {
                    start_sample,
                    frames: 0,
                    wrapped_loop: false,
                },
                start_sample,
            );
        }
        if !self.loop_enabled || self.loop_end <= self.loop_start || start_sample >= self.loop_end {
            let end = start_sample + max_frames as u64;
            return (
                TransportSlice {
                    start_sample,
                    frames: max_frames,
                    wrapped_loop: false,
                },
                end,
            );
        }

        let until_loop_end = (self.loop_end - start_sample) as usize;
        if max_frames >= until_loop_end {
            (
                TransportSlice {
                    start_sample,
                    frames: until_loop_end,
                    wrapped_loop: true,
                },
                self.loop_start,
            )
        } else {
            (
                TransportSlice {
                    start_sample,
                    frames: max_frames,
                    wrapped_loop: false,
                },
                start_sample + max_frames as u64,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_block_across_loop_boundary_monotonically() {
        let mut t = Transport::default();
        t.set_loop(100, 200, true);

        let (s0, pos) = t.next_slice(170, 64);
        assert_eq!(
            s0,
            TransportSlice {
                start_sample: 170,
                frames: 30,
                wrapped_loop: true,
            }
        );
        assert_eq!(pos, 100);

        let (s1, pos) = t.next_slice(pos, 64 - s0.frames);
        assert_eq!(
            s1,
            TransportSlice {
                start_sample: 100,
                frames: 34,
                wrapped_loop: false,
            }
        );
        assert_eq!(pos, 134);
    }

    #[test]
    fn handles_loop_shorter_than_block_without_overrunning_loop_end() {
        let mut t = Transport::default();
        t.set_loop(100, 104, true);

        let mut pos = 103;
        let mut remaining = 10;
        let mut slices = Vec::new();
        while remaining > 0 {
            let (slice, next) = t.next_slice(pos, remaining);
            assert!(slice.start_sample + slice.frames as u64 <= 104);
            slices.push(slice);
            pos = next;
            remaining -= slice.frames;
        }
        assert_eq!(
            slices,
            vec![
                TransportSlice {
                    start_sample: 103,
                    frames: 1,
                    wrapped_loop: true
                },
                TransportSlice {
                    start_sample: 100,
                    frames: 4,
                    wrapped_loop: true
                },
                TransportSlice {
                    start_sample: 100,
                    frames: 4,
                    wrapped_loop: true
                },
                TransportSlice {
                    start_sample: 100,
                    frames: 1,
                    wrapped_loop: false
                },
            ]
        );
        assert_eq!(pos, 101);
    }
}
