//! Fixed-capacity planar stereo audio block ([`StereoBuffer`]) and interleaved output conversion.

/// Maximum frames processed per internal engine sub-block (`128` frames).
pub const MAX_BLOCK_SIZE: usize = 128;

/// Fixed-capacity planar stereo audio block ([`MAX_BLOCK_SIZE`] frames per channel, stack-allocated
/// with zero heap allocations).
// TODO: When adding multi-channel buses or a DSP node graph, introduce a lightweight borrowed view
// (e.g. `AudioBusMut<'a> { channels: &'a mut [&'a mut [f32]], frames: usize }`) backed by flat
// contiguous storage so `StereoBuffer` and wider buses can share processor interfaces without a trait.
#[derive(Clone, Debug)]
pub struct StereoBuffer {
    left: [f32; MAX_BLOCK_SIZE],
    right: [f32; MAX_BLOCK_SIZE],
}

impl Default for StereoBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl StereoBuffer {
    pub const fn new() -> Self {
        Self {
            left: [0.0; MAX_BLOCK_SIZE],
            right: [0.0; MAX_BLOCK_SIZE],
        }
    }

    /// Zero the first `frames` samples of both channels (clamped to [`MAX_BLOCK_SIZE`]).
    pub fn clear(&mut self, frames: usize) {
        let n = frames.min(MAX_BLOCK_SIZE);
        self.left[..n].fill(0.0);
        self.right[..n].fill(0.0);
    }

    pub fn left(&self) -> &[f32] {
        &self.left
    }

    pub fn right(&self) -> &[f32] {
        &self.right
    }

    /// Borrow mutable `(left, right)` channel slices of length `frames.min(MAX_BLOCK_SIZE)`.
    pub fn stereo_mut(&mut self, frames: usize) -> (&mut [f32], &mut [f32]) {
        let n = frames.min(MAX_BLOCK_SIZE);
        (&mut self.left[..n], &mut self.right[..n])
    }

    fn write_interleaved_with<T>(
        &self,
        frames: usize,
        out: &mut [T],
        out_channels: usize,
        zero: T,
        convert: impl Fn(f32) -> T,
    ) where
        T: Copy,
    {
        if out_channels == 0 {
            return;
        }
        let n = frames.min(MAX_BLOCK_SIZE).min(out.len() / out_channels);

        for (i, out_frame) in out.chunks_exact_mut(out_channels).take(n).enumerate() {
            if out_channels == 1 {
                out_frame[0] = convert(0.5 * (self.left[i] + self.right[i]));
            } else {
                out_frame[0] = convert(self.left[i]);
                out_frame[1] = convert(self.right[i]);
                out_frame[2..].fill(zero);
            }
        }
    }

    /// Interleave the first `frames` stereo frames into an output `f32` audio slice.
    ///
    /// Downmixes to `0.5 * (L + R)` when `out_channels == 1` and zero-fills channels `>= 2`.
    pub fn write_interleaved(&self, frames: usize, out: &mut [f32], out_channels: usize) {
        self.write_interleaved_with(frames, out, out_channels, 0.0, |s| s);
    }

    /// Clamp to `[-1.0, 1.0]`, round to `i16`, and interleave the first `frames` stereo frames into
    /// an output `i16` audio slice (same channel mapping as [`StereoBuffer::write_interleaved`]).
    pub fn write_interleaved_i16(&self, frames: usize, out: &mut [i16], out_channels: usize) {
        let scale = i16::MAX as f32;
        self.write_interleaved_with(frames, out, out_channels, 0, |s| {
            (s.clamp(-1.0, 1.0) * scale).round() as i16
        });
    }
}
