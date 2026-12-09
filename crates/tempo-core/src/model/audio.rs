//! Decoded PCM audio storage ([`AudioData`]), typed [`DecodeError`], and cooperative Symphonia
//! file decoding.

use std::fs::File;
use std::path::{Path, PathBuf};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CODEC_TYPE_FLAC, CODEC_TYPE_NULL, CODEC_TYPE_PCM_ALAW, CODEC_TYPE_PCM_F32BE,
    CODEC_TYPE_PCM_F32BE_PLANAR, CODEC_TYPE_PCM_F32LE, CODEC_TYPE_PCM_F32LE_PLANAR,
    CODEC_TYPE_PCM_F64BE, CODEC_TYPE_PCM_F64BE_PLANAR, CODEC_TYPE_PCM_F64LE,
    CODEC_TYPE_PCM_F64LE_PLANAR, CODEC_TYPE_PCM_MULAW, CODEC_TYPE_PCM_S8, CODEC_TYPE_PCM_S8_PLANAR,
    CODEC_TYPE_PCM_S16BE, CODEC_TYPE_PCM_S16BE_PLANAR, CODEC_TYPE_PCM_S16LE,
    CODEC_TYPE_PCM_S16LE_PLANAR, CODEC_TYPE_PCM_S24BE, CODEC_TYPE_PCM_S24BE_PLANAR,
    CODEC_TYPE_PCM_S24LE, CODEC_TYPE_PCM_S24LE_PLANAR, CODEC_TYPE_PCM_S32BE,
    CODEC_TYPE_PCM_S32BE_PLANAR, CODEC_TYPE_PCM_S32LE, CODEC_TYPE_PCM_S32LE_PLANAR,
    CODEC_TYPE_PCM_U8, CODEC_TYPE_PCM_U8_PLANAR, CODEC_TYPE_PCM_U16BE, CODEC_TYPE_PCM_U16BE_PLANAR,
    CODEC_TYPE_PCM_U16LE, CODEC_TYPE_PCM_U16LE_PLANAR, CODEC_TYPE_PCM_U24BE,
    CODEC_TYPE_PCM_U24BE_PLANAR, CODEC_TYPE_PCM_U24LE, CODEC_TYPE_PCM_U24LE_PLANAR,
    CODEC_TYPE_PCM_U32BE, CODEC_TYPE_PCM_U32BE_PLANAR, CODEC_TYPE_PCM_U32LE,
    CODEC_TYPE_PCM_U32LE_PLANAR, CodecType, DecoderOptions,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use thiserror::Error;

use super::time::AssetSample;

/// Generous internal headroom ceiling (`1000.0`, `+60 dBFS`) preventing corrupt source floats from
/// overflowing `f32` into `Inf`/`NaN` downstream.
pub const INTERNAL_SAMPLE_CEILING: f32 = 1000.0;

/// Subnormal flush threshold (`1e-24`, `-480 dBFS`), inaudible and bit-transparent for real audio.
const SUBNORMAL_FLOOR: f32 = 1e-24;

/// Sanitize one internal PCM sample: replace non-finite/subnormal floats with `0.0` and clamp
/// extreme magnitudes to `±`[`INTERNAL_SAMPLE_CEILING`].
#[inline]
pub fn sanitize_internal_sample(s: f32) -> f32 {
    if !s.is_finite() || s.abs() < SUBNORMAL_FLOOR {
        0.0
    } else if s.abs() > INTERNAL_SAMPLE_CEILING {
        s.clamp(-INTERNAL_SAMPLE_CEILING, INTERNAL_SAMPLE_CEILING)
    } else {
        s
    }
}

/// Errors produced when decoding an audio file into [`AudioData`].
#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("decode cancelled")]
    Cancelled,
    #[error("failed to open {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to probe {path}: {source}")]
    Probe {
        path: PathBuf,
        #[source]
        source: SymphoniaError,
    },
    #[error("no supported audio track in {path}")]
    NoAudioTrack { path: PathBuf },
    #[error("packet read error: {0}")]
    PacketRead(#[source] SymphoniaError),
    #[error("decode error: {0}")]
    Decode(#[source] SymphoniaError),
    #[error("truncated audio in {path}: expected {expected} frames, decoded {decoded}")]
    Truncated {
        path: PathBuf,
        expected: u64,
        decoded: usize,
    },
    #[error("decoded 0 frames from {path}")]
    Empty { path: PathBuf },
}

/// Immutable decoded PCM audio shared zero-copy across playback, bounce, and GPU waveforms.
///
/// Enforces invariants at construction:
/// - `sample_rate > 0`
/// - `1 <= num_channels() <= 2`
/// - Every channel plane and `mono_mix` has identical, non-zero length `frame_count()`
/// - Every sample is finite and sanitized via [`sanitize_internal_sample`]
#[derive(Debug)]
pub struct AudioData {
    sample_rate: u32,
    channels: Vec<Vec<f32>>,
    mono_mix: Vec<f32>,
}

impl AudioData {
    /// Construct validated [`AudioData`] from 1 or 2 equal-length, non-empty planar `f32` channels.
    ///
    /// Sanitizes every sample via [`sanitize_internal_sample`] and builds `mono_mix`. Returns
    /// `None` if `sample_rate == 0`, `channels` is empty or has > 2 planes, channels are empty, or
    /// channel lengths differ.
    pub fn from_planar(sample_rate: u32, mut channels: Vec<Vec<f32>>) -> Option<Self> {
        if sample_rate == 0 || channels.is_empty() || channels.len() > 2 {
            return None;
        }
        let frames = channels[0].len();
        if frames == 0 || channels.iter().any(|ch| ch.len() != frames) {
            return None;
        }
        for ch in &mut channels {
            for s in ch.iter_mut() {
                *s = sanitize_internal_sample(*s);
            }
        }
        let mono_mix = if channels.len() == 1 {
            channels[0].clone()
        } else {
            channels[0]
                .iter()
                .zip(channels[1].iter())
                .map(|(&l, &r)| 0.5 * (l + r))
                .collect()
        };
        Some(Self {
            sample_rate,
            channels,
            mono_mix,
        })
    }

    /// Native sample rate in Hz (guaranteed `> 0`).
    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Read-only planar channels (`channels()[ch][frame]`), 1 or 2 planes of length `frame_count()`.
    #[inline]
    pub fn channels(&self) -> &[Vec<f32>] {
        &self.channels
    }

    /// Read-only slice for channel `ch` (returns `None` if `ch >= num_channels()`).
    #[inline]
    pub fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.channels.get(ch).map(Vec::as_slice)
    }

    /// Mono `f32` mixdown (`0.5 * (L + R)` for stereo) of length `frame_count()`.
    #[inline]
    pub fn mono_mix(&self) -> &[f32] {
        &self.mono_mix
    }

    #[inline]
    pub fn frame_count(&self) -> usize {
        self.mono_mix.len()
    }

    #[inline]
    pub fn total_samples(&self) -> AssetSample {
        AssetSample(self.mono_mix.len() as u64)
    }

    #[inline]
    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }

    /// Total duration in seconds at this asset's native [`AudioData::sample_rate`].
    pub fn duration_seconds(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate as f64
    }

    /// Decode a WAV, MP3, FLAC, or OGG file into planar `f32` channels and a mono mixdown.
    ///
    /// Trims explicit gapless `delay`/`padding` metadata and sanitizes every sample via
    /// [`sanitize_internal_sample`].
    pub fn decode_file(path: &Path) -> Result<Self, DecodeError> {
        Self::decode_file_cancellable(path, || false)
    }

    /// Decode a WAV, MP3, FLAC, or OGG file, cooperatively aborting when `is_cancelled()` is `true`.
    ///
    /// Cancellation is polled before opening the file and before each packet read. Selects the
    /// first track supported by the enabled decoder registry, fails on corrupt packets or
    /// truncated PCM/FLAC payloads, and caps output to mono or stereo.
    pub fn decode_file_cancellable(
        path: &Path,
        mut is_cancelled: impl FnMut() -> bool,
    ) -> Result<Self, DecodeError> {
        if is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        let file = File::open(path).map_err(|source| DecodeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &format_options(),
                &MetadataOptions::default(),
            )
            .map_err(|source| DecodeError::Probe {
                path: path.to_path_buf(),
                source,
            })?;

        let mut format = probed.format;
        let codecs = symphonia::default::get_codecs();
        // Pick the first track for which an enabled decoder can actually be constructed so
        // multi-track containers (e.g. Ogg with Opus + Vorbis) select the playable stream.
        let (track_id, codec, expected_n_frames, mut sample_rate, mut decoder) = format
            .tracks()
            .iter()
            .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .find_map(|t| {
                let dec = codecs
                    .make(&t.codec_params, &DecoderOptions::default())
                    .ok()?;
                Some((
                    t.id,
                    t.codec_params.codec,
                    t.codec_params.n_frames,
                    t.codec_params.sample_rate.filter(|&r| r > 0),
                    dec,
                ))
            })
            .ok_or_else(|| DecodeError::NoAudioTrack {
                path: path.to_path_buf(),
            })?;

        let mut channels: Vec<Vec<f32>> = Vec::new();
        let mut mono_mix: Vec<f32> = Vec::new();
        let mut sample_buf: Option<SampleBuffer<f32>> = None;
        let mut sample_buf_frames: usize = 0;
        let mut sample_buf_channels: usize = 0;

        loop {
            if is_cancelled() {
                return Err(DecodeError::Cancelled);
            }
            let packet = match format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => {
                    // Only decode the first logical stream of chained containers (e.g. chained Ogg)
                    // so decoded PCM preserves a single sample rate and channel layout.
                    break;
                }
                Err(e) => return Err(DecodeError::PacketRead(e)),
            };

            if packet.track_id() != track_id {
                continue;
            }

            let decoded = decoder.decode(&packet).map_err(DecodeError::Decode)?;
            if decoded.frames() == 0 {
                continue;
            }

            let spec = *decoded.spec();
            if sample_rate.is_none() && spec.rate > 0 {
                sample_rate = Some(spec.rate);
            }
            let ch_count = spec.channels.count();
            if ch_count == 0 {
                continue;
            }

            if channels.is_empty() {
                // Playback renders mono or stereo (channels 0..2); retain up to 2 channels so
                // decoded playback and waveform display agree on audible content.
                channels.resize_with(ch_count.min(2), Vec::new);
            }

            // Reallocate when variable-block-size or variable-channel codecs exceed buffer capacity.
            let needed_frames = decoded.capacity();
            if sample_buf.is_none()
                || needed_frames > sample_buf_frames
                || ch_count != sample_buf_channels
            {
                sample_buf = Some(SampleBuffer::<f32>::new(needed_frames as u64, spec));
                sample_buf_frames = needed_frames;
                sample_buf_channels = ch_count;
            }
            let buf = sample_buf.as_mut().expect("sample buffer initialized");
            buf.copy_interleaved_ref(decoded);
            let interleaved = buf.samples();

            for frame in interleaved.chunks_exact(ch_count) {
                let left = sanitize_internal_sample(frame[0]);
                if channels.len() == 1 {
                    channels[0].push(left);
                    mono_mix.push(left);
                } else {
                    let right = if ch_count > 1 {
                        sanitize_internal_sample(frame[1])
                    } else {
                        left
                    };
                    channels[0].push(left);
                    channels[1].push(right);
                    mono_mix.push(0.5 * (left + right));
                }
            }
        }

        if has_authoritative_n_frames(codec) {
            if let Some(expected) = expected_n_frames {
                if (mono_mix.len() as u64) < expected {
                    return Err(DecodeError::Truncated {
                        path: path.to_path_buf(),
                        expected,
                        decoded: mono_mix.len(),
                    });
                }
            }
        }

        let (delay, padding) = format
            .tracks()
            .iter()
            .find(|t| t.id == track_id)
            .map(|t| {
                (
                    t.codec_params.delay.unwrap_or(0) as usize,
                    t.codec_params.padding.unwrap_or(0) as usize,
                )
            })
            .unwrap_or((0, 0));

        if delay > 0 || padding > 0 {
            let total = mono_mix.len();
            let trim_start = delay.min(total);
            let trim_end = padding.min(total - trim_start);
            let end = total - trim_end;
            for ch in &mut channels {
                ch.truncate(end);
                if trim_start > 0 {
                    ch.drain(..trim_start);
                }
            }
            mono_mix.truncate(end);
            if trim_start > 0 {
                mono_mix.drain(..trim_start);
            }
        }

        if mono_mix.is_empty() {
            return Err(DecodeError::Empty {
                path: path.to_path_buf(),
            });
        }

        Ok(Self {
            sample_rate: sample_rate.unwrap_or(48_000),
            channels,
            mono_mix,
        })
    }
}

fn has_authoritative_n_frames(codec: CodecType) -> bool {
    matches!(
        codec,
        CODEC_TYPE_FLAC
            | CODEC_TYPE_PCM_S32LE
            | CODEC_TYPE_PCM_S32LE_PLANAR
            | CODEC_TYPE_PCM_S32BE
            | CODEC_TYPE_PCM_S32BE_PLANAR
            | CODEC_TYPE_PCM_S24LE
            | CODEC_TYPE_PCM_S24LE_PLANAR
            | CODEC_TYPE_PCM_S24BE
            | CODEC_TYPE_PCM_S24BE_PLANAR
            | CODEC_TYPE_PCM_S16LE
            | CODEC_TYPE_PCM_S16LE_PLANAR
            | CODEC_TYPE_PCM_S16BE
            | CODEC_TYPE_PCM_S16BE_PLANAR
            | CODEC_TYPE_PCM_S8
            | CODEC_TYPE_PCM_S8_PLANAR
            | CODEC_TYPE_PCM_U32LE
            | CODEC_TYPE_PCM_U32LE_PLANAR
            | CODEC_TYPE_PCM_U32BE
            | CODEC_TYPE_PCM_U32BE_PLANAR
            | CODEC_TYPE_PCM_U24LE
            | CODEC_TYPE_PCM_U24LE_PLANAR
            | CODEC_TYPE_PCM_U24BE
            | CODEC_TYPE_PCM_U24BE_PLANAR
            | CODEC_TYPE_PCM_U16LE
            | CODEC_TYPE_PCM_U16LE_PLANAR
            | CODEC_TYPE_PCM_U16BE
            | CODEC_TYPE_PCM_U16BE_PLANAR
            | CODEC_TYPE_PCM_U8
            | CODEC_TYPE_PCM_U8_PLANAR
            | CODEC_TYPE_PCM_F32LE
            | CODEC_TYPE_PCM_F32LE_PLANAR
            | CODEC_TYPE_PCM_F32BE
            | CODEC_TYPE_PCM_F32BE_PLANAR
            | CODEC_TYPE_PCM_F64LE
            | CODEC_TYPE_PCM_F64LE_PLANAR
            | CODEC_TYPE_PCM_F64BE
            | CODEC_TYPE_PCM_F64BE_PLANAR
            | CODEC_TYPE_PCM_ALAW
            | CODEC_TYPE_PCM_MULAW
    )
}

fn format_options() -> FormatOptions {
    FormatOptions {
        // Keep Symphonia's built-in gapless packet trimmer disabled: on headerless VBR MP3s
        // Symphonia estimates `n_frames` from frame 0's bitrate and truncates later packets.
        // Explicit `codec_params.delay` and `codec_params.padding` are trimmed after decoding.
        enable_gapless: false,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_planar_enforces_invariants_and_sanitizes() {
        assert!(AudioData::from_planar(0, vec![vec![0.5]]).is_none());
        assert!(AudioData::from_planar(48_000, vec![]).is_none());
        assert!(AudioData::from_planar(48_000, vec![vec![]]).is_none());
        assert!(AudioData::from_planar(48_000, vec![vec![0.1, 0.2], vec![0.1]]).is_none());
        assert!(
            AudioData::from_planar(48_000, vec![vec![0.1], vec![0.2], vec![0.3]]).is_none()
        );

        let stereo = AudioData::from_planar(
            48_000,
            vec![vec![f32::NAN, 0.4], vec![1e35, 0.6]],
        )
        .expect("valid stereo");
        assert_eq!(stereo.sample_rate(), 48_000);
        assert_eq!(stereo.num_channels(), 2);
        assert_eq!(stereo.frame_count(), 2);
        assert_eq!(stereo.channel(0).unwrap(), &[0.0, 0.4]);
        assert_eq!(stereo.channel(1).unwrap(), &[1000.0, 0.6]);
        assert_eq!(stereo.mono_mix(), &[500.0, 0.5]);
    }

    #[test]
    fn decode_cancelled_returns_typed_error() {
        let err = AudioData::decode_file_cancellable(Path::new("nonexistent.wav"), || true)
            .expect_err("expected Cancelled error");
        assert!(matches!(err, DecodeError::Cancelled));
    }

    #[test]
    fn decode_truncated_wav_returns_truncated_error() {
        // Header claims 100 mono 16-bit frames (200 bytes), but only 20 frames (40 bytes) follow.
        let declared_bytes = 200u32;
        let actual_bytes = 40usize;
        let mut wav = Vec::with_capacity(44 + actual_bytes);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + declared_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&declared_bytes.to_le_bytes());
        wav.resize(44 + actual_bytes, 0);

        let path = std::env::temp_dir().join(format!(
            "tempo_core_truncated_wav_{}.wav",
            std::process::id()
        ));
        std::fs::write(&path, &wav).unwrap();
        let err = AudioData::decode_file(&path).expect_err("truncated wav must fail");
        let _ = std::fs::remove_file(&path);
        assert!(matches!(
            err,
            DecodeError::Truncated {
                expected: 100,
                decoded: 20,
                ..
            }
        ));
    }

    #[test]
    fn decode_float_wav_sanitizes_nan_inf_subnormal_and_extreme_values() {
        let samples = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1e-30_f32,
            1e35_f32,
            -1e35_f32,
            0.5_f32,
            -2.5_f32,
        ];
        let data_bytes = (samples.len() * 4) as u32;
        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }

        let path = std::env::temp_dir().join(format!(
            "tempo_core_float_nan_sanitize_{}.wav",
            std::process::id()
        ));
        std::fs::write(&path, &wav).unwrap();
        let decoded = AudioData::decode_file(&path).expect("float wav should decode");
        let _ = std::fs::remove_file(&path);

        assert_eq!(
            decoded.channel(0).unwrap(),
            &[0.0, 0.0, 0.0, 0.0, 1000.0, -1000.0, 0.5, -2.5]
        );
        assert_eq!(decoded.mono_mix(), decoded.channel(0).unwrap());
    }

    #[test]
    fn gapless_mp3_probe_and_decode_trim_encoder_delay_and_padding() {
        // MPEG-1 Layer 3, 128 kbps, 44.1 kHz, Mono, no CRC -> 417 bytes/frame, 1152 samples/frame.
        const HEADER: [u8; 4] = [0xFF, 0xFB, 0x90, 0xC4];
        const FRAME_LEN: usize = 417;

        // Frame 0: Xing + Lavf gapless header for 3 audio frames (3 * 1152 = 3456 raw samples),
        // with delay_raw = 576 (enc_delay = 529 + 576 = 1105) and padding_raw = 1100
        // (enc_padding = 1100 - 529 = 571) -> 3456 - 1105 - 571 = 1780 trimmed samples.
        let mut xing = [0u8; FRAME_LEN];
        xing[..4].copy_from_slice(&HEADER);
        // Mono MPEG-1 side info is 17 bytes (offset 4..21); Xing tag begins at byte 21.
        xing[21..25].copy_from_slice(b"Xing");
        xing[25..29].copy_from_slice(&1u32.to_be_bytes()); // flags: frames present
        xing[29..33].copy_from_slice(&3u32.to_be_bytes()); // 3 audio frames
        xing[33..42].copy_from_slice(b"Lavf58.76");
        let trim_packed: u32 = (576u32 << 12) | 1100u32;
        xing[54] = ((trim_packed >> 16) & 0xFF) as u8;
        xing[55] = ((trim_packed >> 8) & 0xFF) as u8;
        xing[56] = (trim_packed & 0xFF) as u8;

        let mut silent_frame = [0u8; FRAME_LEN];
        silent_frame[..4].copy_from_slice(&HEADER);

        let mut mp3 = Vec::with_capacity(FRAME_LEN * 4);
        mp3.extend_from_slice(&xing);
        for _ in 0..3 {
            mp3.extend_from_slice(&silent_frame);
        }

        let path = std::env::temp_dir().join(format!(
            "tempo_core_gapless_mp3_test_{}.mp3",
            std::process::id()
        ));
        std::fs::write(&path, &mp3).unwrap();

        let decoded = AudioData::decode_file(&path).expect("mp3 should decode");
        let _ = std::fs::remove_file(&path);

        assert_eq!(decoded.sample_rate(), 44_100);
        assert_eq!(decoded.frame_count(), 1780);
    }

    #[test]
    fn headerless_vbr_mp3_is_not_truncated_by_estimated_frame_count() {
        // Frame 0: MPEG-1 Layer 3, 320 kbps, 44.1 kHz, Mono -> 1044 bytes, 1152 samples.
        const HEADER_320K: [u8; 4] = [0xFF, 0xFB, 0xE0, 0xC4];
        const FRAME_320K_LEN: usize = 1044;
        // Frames 1..=5: MPEG-1 Layer 3, 128 kbps, 44.1 kHz, Mono -> 417 bytes, 1152 samples.
        const HEADER_128K: [u8; 4] = [0xFF, 0xFB, 0x90, 0xC4];
        const FRAME_128K_LEN: usize = 417;

        let mut frame0 = [0u8; FRAME_320K_LEN];
        frame0[..4].copy_from_slice(&HEADER_320K);
        let mut frame_lo = [0u8; FRAME_128K_LEN];
        frame_lo[..4].copy_from_slice(&HEADER_128K);

        let mut mp3 = Vec::with_capacity(FRAME_320K_LEN + 5 * FRAME_128K_LEN);
        mp3.extend_from_slice(&frame0);
        for _ in 0..5 {
            mp3.extend_from_slice(&frame_lo);
        }

        let path = std::env::temp_dir().join(format!(
            "tempo_core_vbr_mp3_test_{}.mp3",
            std::process::id()
        ));
        std::fs::write(&path, &mp3).unwrap();

        let decoded = AudioData::decode_file(&path).expect("headerless VBR mp3 should decode");
        let _ = std::fs::remove_file(&path);

        assert_eq!(decoded.sample_rate(), 44_100);
        assert_eq!(decoded.frame_count(), 6 * 1152);
    }
}
