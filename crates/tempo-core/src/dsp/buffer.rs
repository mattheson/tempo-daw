//! Fixed-capacity planar stereo audio block ([`StereoBuffer`]) and interleaved output conversion.

use super::sanitizer::{sanitize_slice, sanitize_track_slice};

/// Maximum frames processed per internal engine sub-block (`128` frames).
pub const MAX_BLOCK_SIZE: usize = 128;

/// Stack-allocated planar stereo audio block ([`MAX_BLOCK_SIZE`] frames per channel, zero heap
/// allocations).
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

    /// Zero the first `frames.min(MAX_BLOCK_SIZE)` samples of both channels.
    pub fn clear(&mut self, frames: usize) {
        let n = frames.min(MAX_BLOCK_SIZE);
        self.left[..n].fill(0.0);
        self.right[..n].fill(0.0);
    }

    pub fn left(&self) -> &[f32; MAX_BLOCK_SIZE] {
        &self.left
    }

    pub fn right(&self) -> &[f32; MAX_BLOCK_SIZE] {
        &self.right
    }

    /// Borrow immutable `(left, right)` channel slices of length `frames.min(MAX_BLOCK_SIZE)`.
    pub fn stereo(&self, frames: usize) -> (&[f32], &[f32]) {
        let n = frames.min(MAX_BLOCK_SIZE);
        (&self.left[..n], &self.right[..n])
    }

    /// Borrow mutable `(left, right)` channel slices of length `frames.min(MAX_BLOCK_SIZE)`.
    pub fn stereo_mut(&mut self, frames: usize) -> (&mut [f32], &mut [f32]) {
        let n = frames.min(MAX_BLOCK_SIZE);
        (&mut self.left[..n], &mut self.right[..n])
    }

    /// Apply [`sanitize_track_slice`] to both channels for the first `frames.min(MAX_BLOCK_SIZE)`
    /// frames.
    pub fn sanitize_track(&mut self, frames: usize) {
        let n = frames.min(MAX_BLOCK_SIZE);
        sanitize_track_slice(&mut self.left[..n]);
        sanitize_track_slice(&mut self.right[..n]);
    }

    /// Apply [`sanitize_slice`] to both channels for the first `frames.min(MAX_BLOCK_SIZE)` frames.
    ///
    /// Always sanitizes both channels even when the left channel clips.
    ///
    /// Returns `true` if either channel had any finite sample exceeding `±1.0`.
    pub fn sanitize_master(&mut self, frames: usize) -> bool {
        let n = frames.min(MAX_BLOCK_SIZE);
        let clipped_l = sanitize_slice(&mut self.left[..n]);
        let clipped_r = sanitize_slice(&mut self.right[..n]);
        clipped_l | clipped_r
    }

    fn write_interleaved_with<T>(
        &self,
        frames: usize,
        out: &mut [T],
        out_channels: usize,
        zero: T,
        convert: impl Fn(f32) -> T,
    ) -> usize
    where
        T: Copy,
    {
        if out_channels == 0 {
            return 0;
        }
        let n = frames.min(MAX_BLOCK_SIZE).min(out.len() / out_channels);

        for (i, out_frame) in out.chunks_exact_mut(out_channels).take(n).enumerate() {
            if out_channels == 1 {
                // Scale each channel before summing so extreme finite inputs cannot overflow to Inf.
                out_frame[0] = convert(0.5 * self.left[i] + 0.5 * self.right[i]);
            } else {
                out_frame[0] = convert(self.left[i]);
                out_frame[1] = convert(self.right[i]);
                out_frame[2..].fill(zero);
            }
        }

        n
    }

    /// Interleave the first `frames` stereo frames into `out` and return the frame count written.
    ///
    /// - Writes `n = min(frames, MAX_BLOCK_SIZE, out.len() / out_channels)` frames in
    ///   `O(n * out_channels)`.
    /// - Returns `0` when `out_channels == 0`.
    /// - Downmixes to `0.5 * L + 0.5 * R` when `out_channels == 1`.
    /// - Zero-fills channels `>= 2` and leaves any trailing partial frame untouched.
    pub fn write_interleaved(&self, frames: usize, out: &mut [f32], out_channels: usize) -> usize {
        self.write_interleaved_with(frames, out, out_channels, 0.0, |s| s)
    }

    /// Quantize to symmetric `i16` (`[-1.0, 1.0] -> [-32767, 32767]`), interleave into `out`, and
    /// return the frame count written.
    ///
    /// Widens clamped samples to `f64` before scaling to avoid double-rounding near half-integers.
    ///
    /// Non-finite samples (`NaN`/`±Inf`) are zeroed rather than saturated to full scale.
    ///
    /// Channel mapping, work bound (`O(n * out_channels)`), and bounds handling match
    /// [`StereoBuffer::write_interleaved`].
    pub fn write_interleaved_i16(
        &self,
        frames: usize,
        out: &mut [i16],
        out_channels: usize,
    ) -> usize {
        let scale = i16::MAX as f64;
        self.write_interleaved_with(frames, out, out_channels, 0, |s| {
            if !s.is_finite() {
                0
            } else {
                ((s.clamp(-1.0, 1.0) as f64) * scale).round() as i16
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::INTERNAL_SAMPLE_CEILING;

    #[test]
    fn clear_and_slice_accessors_clamp_to_max_block_size() {
        let mut buf = StereoBuffer::new();
        {
            let (l, r) = buf.stereo_mut(MAX_BLOCK_SIZE + 64);
            assert_eq!(l.len(), MAX_BLOCK_SIZE);
            assert_eq!(r.len(), MAX_BLOCK_SIZE);
            l.fill(0.5);
            r.fill(-0.25);
        }

        buf.clear(0);
        assert_eq!(buf.left()[0], 0.5);
        assert_eq!(buf.right()[0], -0.25);

        buf.clear(4);
        let (l, r) = buf.stereo(6);
        assert_eq!(l, &[0.0, 0.0, 0.0, 0.0, 0.5, 0.5]);
        assert_eq!(r, &[0.0, 0.0, 0.0, 0.0, -0.25, -0.25]);

        buf.clear(MAX_BLOCK_SIZE + 99);
        assert!(buf.left().iter().all(|&s| s == 0.0));
        assert!(buf.right().iter().all(|&s| s == 0.0));
        assert_eq!(buf.stereo(0), (&[][..], &[][..]));
        assert_eq!(buf.stereo(MAX_BLOCK_SIZE + 10).0.len(), MAX_BLOCK_SIZE);
    }

    #[test]
    fn sanitize_master_sanitizes_both_channels_without_short_circuiting() {
        let mut buf = StereoBuffer::new();
        {
            let (l, r) = buf.stereo_mut(4);
            l.copy_from_slice(&[2.5, 0.5, f32::NAN, 99.0]);
            r.copy_from_slice(&[f32::NAN, -3.0, f32::INFINITY, 99.0]);
        }

        // Only sanitize the first 3 frames; frame 3 must remain untouched.
        assert!(buf.sanitize_master(3));
        assert_eq!(buf.stereo(4).0, &[1.0, 0.5, 0.0, 99.0]);
        assert_eq!(buf.stereo(4).1, &[0.0, -1.0, 0.0, 99.0]);

        // Re-running on clean range reports false.
        assert!(!buf.sanitize_master(3));
    }

    #[test]
    fn sanitize_track_preserves_headroom_and_bounds_extremes() {
        let mut buf = StereoBuffer::new();
        {
            let (l, r) = buf.stereo_mut(3);
            l.copy_from_slice(&[4.0, f32::NAN, 1e20]);
            r.copy_from_slice(&[-8.0, 1e-30, -1e20]);
        }

        buf.sanitize_track(3);
        assert_eq!(buf.stereo(3).0, &[4.0, 0.0, INTERNAL_SAMPLE_CEILING]);
        assert_eq!(buf.stereo(3).1, &[-8.0, 0.0, -INTERNAL_SAMPLE_CEILING]);
    }

    #[test]
    fn write_interleaved_f32_handles_channel_layouts_bounds_and_extremes() {
        let mut buf = StereoBuffer::new();
        {
            let (l, r) = buf.stereo_mut(3);
            l.copy_from_slice(&[0.25, f32::MAX, -0.5]);
            r.copy_from_slice(&[0.75, f32::MAX, 0.5]);
        }

        // 0 channels is a safe no-op.
        let mut zero_ch = [9.0_f32; 4];
        assert_eq!(buf.write_interleaved(3, &mut zero_ch, 0), 0);
        assert_eq!(zero_ch, [9.0; 4]);

        // Mono downmix avoids f32::MAX + f32::MAX overflow.
        let mut mono = [9.0_f32; 4];
        assert_eq!(buf.write_interleaved(3, &mut mono, 1), 3);
        assert_eq!(mono[0], 0.5);
        assert!(mono[1].is_finite() && mono[1] == f32::MAX);
        assert_eq!(mono[2], 0.0);
        assert_eq!(mono[3], 9.0);

        // 4-channel output zero-fills channels 2.. and leaves trailing partial frame untouched.
        let mut quad = [9.0_f32; 10]; // 2 full frames (8 samples) + 2 trailing samples
        assert_eq!(buf.write_interleaved(3, &mut quad, 4), 2);
        assert_eq!(quad[0..4], [0.25, 0.75, 0.0, 0.0]);
        assert_eq!(quad[4..8], [f32::MAX, f32::MAX, 0.0, 0.0]);
        assert_eq!(quad[8..10], [9.0, 9.0]);

        // Oversized `frames` clamps cleanly to MAX_BLOCK_SIZE.
        let mut big = vec![-1.0_f32; (MAX_BLOCK_SIZE + 4) * 2];
        assert_eq!(buf.write_interleaved(MAX_BLOCK_SIZE + 50, &mut big, 2), MAX_BLOCK_SIZE);
        assert_eq!(big[MAX_BLOCK_SIZE * 2], -1.0);
    }

    #[test]
    fn write_interleaved_i16_quantizes_symmetrically_and_zeros_non_finite() {
        let mut buf = StereoBuffer::new();
        {
            let (l, r) = buf.stereo_mut(4);
            l.copy_from_slice(&[-1.0, 1.0, f32::NAN, f32::INFINITY]);
            r.copy_from_slice(&[0.0, 2.5, f32::NEG_INFINITY, -2.5]);
        }

        let mut stereo = [999_i16; 9]; // 4 frames + 1 trailing sample
        assert_eq!(buf.write_interleaved_i16(4, &mut stereo, 2), 4);
        assert_eq!(
            stereo,
            [-32767, 0, 32767, 32767, 0, 0, 0, -32767, 999]
        );

        let mut mono = [999_i16; 4];
        assert_eq!(buf.write_interleaved_i16(4, &mut mono, 1), 4);
        assert_eq!(mono[0], -16384); // round(-0.5 * 32767) = -16384
        assert_eq!(mono[1], 32767); // 0.5 * 1.0 + 0.5 * 2.5 = 1.75 -> clamped to 1.0
        assert_eq!(mono[2], 0); // NaN + -Inf -> non-finite -> 0
        assert_eq!(mono[3], 0); // +Inf + -2.5 -> +Inf -> non-finite -> 0

        // Guard against f32 double-rounding near half-integers:
        // `0x3f000200 * 32767.0` is `16384.499969482422`, which rounds to `16384`, not `16385`.
        let half_edge = f32::from_bits(0x3f00_0200);
        {
            let (l, r) = buf.stereo_mut(1);
            l[0] = half_edge;
            r[0] = -half_edge;
        }
        let mut exact = [0_i16; 2];
        assert_eq!(buf.write_interleaved_i16(1, &mut exact, 2), 1);
        assert_eq!(exact, [16384, -16384]);
    }
}
