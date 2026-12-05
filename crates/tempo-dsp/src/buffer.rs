/// Maximum frames processed per internal engine sub-block.
pub const MAX_BLOCK_SIZE: usize = 128;

/// Pre-allocated planar (non-interleaved) audio buffer.
/// Channels are stored as separate contiguous `f32` slices for SIMD-friendly DSP.
#[derive(Clone, Debug)]
pub struct AudioBuffer {
    channels: Vec<Vec<f32>>,
    max_frames: usize,
}

impl AudioBuffer {
    pub fn new(num_channels: usize, max_frames: usize) -> Self {
        Self {
            channels: vec![vec![0.0; max_frames]; num_channels],
            max_frames,
        }
    }

    pub fn stereo(max_frames: usize) -> Self {
        Self::new(2, max_frames)
    }

    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Zero the first `frames` samples of every channel (clamped to `max_frames`).
    pub fn clear(&mut self, frames: usize) {
        let n = frames.min(self.max_frames);
        for ch in &mut self.channels {
            ch[..n].fill(0.0);
        }
    }

    pub fn channel(&self, idx: usize) -> &[f32] {
        &self.channels[idx]
    }

    pub fn channel_mut(&mut self, idx: usize) -> &mut [f32] {
        &mut self.channels[idx]
    }

    pub fn stereo_mut(&mut self, frames: usize) -> (&mut [f32], &mut [f32]) {
        let n = frames.min(self.max_frames);
        let (left, rest) = self.channels.split_at_mut(1);
        (&mut left[0][..n], &mut rest[0][..n])
    }

    /// Interleave the first `frames` stereo/multi-channel frames into an OS `f32` audio output slice.
    pub fn write_interleaved(&self, frames: usize, out: &mut [f32], out_channels: usize) {
        if out_channels == 0 || self.channels.is_empty() {
            return;
        }
        let n = frames.min(self.max_frames).min(out.len() / out_channels);
        let src_channels = self.channels.len();

        for (frame_idx, out_frame) in out.chunks_exact_mut(out_channels).take(n).enumerate() {
            if out_channels == 1 && src_channels >= 2 {
                out_frame[0] = 0.5 * (self.channels[0][frame_idx] + self.channels[1][frame_idx]);
            } else {
                for (ch, dst) in out_frame.iter_mut().enumerate() {
                    *dst = if ch < src_channels {
                        self.channels[ch][frame_idx]
                    } else {
                        0.0
                    };
                }
            }
        }
    }

    /// Interleave the first `frames` stereo/multi-channel frames into an OS `i16` audio output slice.
    pub fn write_interleaved_i16(&self, frames: usize, out: &mut [i16], out_channels: usize) {
        if out_channels == 0 || self.channels.is_empty() {
            return;
        }
        let n = frames.min(self.max_frames).min(out.len() / out_channels);
        let src_channels = self.channels.len();
        let scale = i16::MAX as f32;

        for (frame_idx, out_frame) in out.chunks_exact_mut(out_channels).take(n).enumerate() {
            if out_channels == 1 && src_channels >= 2 {
                let s = 0.5 * (self.channels[0][frame_idx] + self.channels[1][frame_idx]);
                out_frame[0] = (s.clamp(-1.0, 1.0) * scale).round() as i16;
            } else {
                for (ch, dst) in out_frame.iter_mut().enumerate() {
                    let s = if ch < src_channels {
                        self.channels[ch][frame_idx]
                    } else {
                        0.0
                    };
                    *dst = (s.clamp(-1.0, 1.0) * scale).round() as i16;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaves_stereo_cleanly() {
        let mut buf = AudioBuffer::stereo(4);
        buf.channel_mut(0)[..3].copy_from_slice(&[0.25, 0.5, 0.75]);
        buf.channel_mut(1)[..3].copy_from_slice(&[-0.25, -0.5, -0.75]);

        let mut interleaved = [0.0f32; 6];
        buf.write_interleaved(3, &mut interleaved, 2);
        assert_eq!(interleaved, [0.25, -0.25, 0.5, -0.5, 0.75, -0.75]);
    }
}
