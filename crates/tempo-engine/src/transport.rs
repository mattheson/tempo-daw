/// One monotonic time range inside a rendered audio block (loop-wrap safe).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportSlice {
    pub start_sample: u64,
    pub out_offset: usize,
    pub frames: usize,
}

/// Pure transport clock with loop-boundary block splitting.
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

    /// Split a block of `frames` starting at `start_sample` at the loop end boundary if active.
    /// Downstream DSP always receives monotonic, non-wrapping slices.
    pub fn split_block(&self, start_sample: u64, frames: usize) -> ([Option<TransportSlice>; 2], u64) {
        if frames == 0 {
            return ([None, None], start_sample);
        }
        if !self.loop_enabled || self.loop_end <= self.loop_start {
            let slice = TransportSlice {
                start_sample,
                out_offset: 0,
                frames,
            };
            return ([Some(slice), None], start_sample + frames as u64);
        }

        let end = start_sample + frames as u64;
        if start_sample < self.loop_end && end > self.loop_end {
            let first_frames = (self.loop_end - start_sample) as usize;
            let second_frames = frames - first_frames;
            let loop_len = self.loop_end - self.loop_start;
            let next_pos = self.loop_start + (second_frames as u64 % loop_len);
            (
                [
                    Some(TransportSlice {
                        start_sample,
                        out_offset: 0,
                        frames: first_frames,
                    }),
                    Some(TransportSlice {
                        start_sample: self.loop_start,
                        out_offset: first_frames,
                        frames: second_frames,
                    }),
                ],
                next_pos,
            )
        } else {
            let next_pos = if end == self.loop_end {
                self.loop_start
            } else {
                end
            };
            (
                [
                    Some(TransportSlice {
                        start_sample,
                        out_offset: 0,
                        frames,
                    }),
                    None,
                ],
                next_pos,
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

        let (slices, next) = t.split_block(170, 64);
        assert_eq!(
            slices[0],
            Some(TransportSlice {
                start_sample: 170,
                out_offset: 0,
                frames: 30,
            })
        );
        assert_eq!(
            slices[1],
            Some(TransportSlice {
                start_sample: 100,
                out_offset: 30,
                frames: 34,
            })
        );
        assert_eq!(next, 134);
    }
}
