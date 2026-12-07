use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Immutable decoded PCM audio shared zero-copy between GPU waveform rendering and audio playback.
#[derive(Debug)]
pub struct AudioData {
    pub sample_rate: u32,
    /// Planar channels (`channels[ch][frame]`), all of length `frame_count()`.
    pub channels: Vec<Vec<f32>>,
    /// Mono mixdown used for GPU waveform mipmap generation.
    pub mono_mix: Vec<f32>,
}

impl AudioData {
    pub fn frame_count(&self) -> usize {
        self.mono_mix.len()
    }

    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }

    pub fn duration_seconds(&self) -> f64 {
        self.frame_count() as f64 / self.sample_rate.max(1) as f64
    }

    /// Probe container metadata without decoding audio packets.
    /// Returns `Ok(Some(seconds))` when the container header reports frame count and sample rate,
    /// `Ok(None)` when the file is a valid decodable audio stream with unknown total length
    /// (e.g. headerless VBR MP3), or `Err` if the file cannot be opened/probed/decoded.
    pub fn probe_duration(path: &Path) -> Result<Option<f64>, String> {
        let file = File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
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
            .map_err(|e| format!("failed to probe {}: {e}", path.display()))?;

        let track = probed
            .format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| format!("no supported audio track in {}", path.display()))?;

        // Validate that a decoder exists for this track before accepting the drop.
        symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("failed to initialize decoder: {e}"))?;

        let duration = match (
            track.codec_params.n_frames.filter(|&n| n > 0),
            track.codec_params.sample_rate.filter(|&r| r > 0),
        ) {
            (Some(frames), Some(sr)) => Some(frames as f64 / sr as f64),
            _ => None,
        };
        Ok(duration)
    }

    /// Decode a WAV, MP3, FLAC, or OGG file into planar `f32` channels and a mono mixdown.
    pub fn decode_file(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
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
            .map_err(|e| format!("failed to probe {}: {e}", path.display()))?;

        let mut format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| format!("no supported audio track in {}", path.display()))?;

        let mut track_id = track.id;
        let mut sample_rate = track.codec_params.sample_rate.filter(|&r| r > 0);
        let mut decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("failed to initialize decoder: {e}"))?;

        let mut channels: Vec<Vec<f32>> = Vec::new();
        let mut mono_mix: Vec<f32> = Vec::new();
        let mut sample_buf: Option<SampleBuffer<f32>> = None;
        let mut sample_buf_frames: usize = 0;
        let mut sample_buf_channels: usize = 0;

        loop {
            let packet = match format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => {
                    // Chained containers (e.g. Ogg) expose a new track list and serial on reset.
                    let Some(next_track) = format
                        .tracks()
                        .iter()
                        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
                    else {
                        break;
                    };
                    track_id = next_track.id;
                    if sample_rate.is_none() {
                        sample_rate = next_track.codec_params.sample_rate.filter(|&r| r > 0);
                    }
                    decoder = symphonia::default::get_codecs()
                        .make(&next_track.codec_params, &DecoderOptions::default())
                        .map_err(|e| format!("failed to reinitialize decoder: {e}"))?;
                    continue;
                }
                Err(e) => return Err(format!("packet read error: {e}")),
            };

            if packet.track_id() != track_id {
                continue;
            }

            let decoded = match decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(e) => return Err(format!("decode error: {e}")),
            };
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
                let left = sanitize_decoded_sample(frame[0]);
                if channels.len() == 1 {
                    channels[0].push(left);
                    mono_mix.push(left);
                } else {
                    let right = if ch_count > 1 {
                        sanitize_decoded_sample(frame[1])
                    } else {
                        left
                    };
                    channels[0].push(left);
                    channels[1].push(right);
                    mono_mix.push(0.5 * (left + right));
                }
            }
        }

        if mono_mix.is_empty() {
            return Err(format!("decoded 0 frames from {}", path.display()));
        }

        Ok(Self {
            sample_rate: sample_rate.unwrap_or(48_000),
            channels,
            mono_mix,
        })
    }
}

fn format_options() -> FormatOptions {
    FormatOptions {
        enable_gapless: true,
        ..Default::default()
    }
}

/// Sanitize decoded `f32` PCM samples so corrupted 32-bit float files containing `NaN`, `Inf`,
/// subnormals, or overflow-prone extreme values cannot poison waveform mipmaps or audio buses.
#[inline]
fn sanitize_decoded_sample(s: f32) -> f32 {
    const DECODED_CEILING: f32 = 1000.0; // +60 dBFS headroom
    if !s.is_finite() || s.abs() < 1e-24 {
        0.0
    } else if s.abs() > DECODED_CEILING {
        s.clamp(-DECODED_CEILING, DECODED_CEILING)
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_workspace_808_wav() {
        let path = Path::new("../../808.wav");
        if !path.exists() {
            return;
        }
        let data = AudioData::decode_file(path).expect("808.wav should decode cleanly");
        assert!(data.sample_rate > 0);
        assert!(data.frame_count() > 0);
        assert!(data.num_channels() >= 1);
        assert_eq!(data.channels[0].len(), data.frame_count());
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
            "tempo_float_nan_sanitize_{}.wav",
            std::process::id()
        ));
        std::fs::write(&path, &wav).unwrap();
        let decoded = AudioData::decode_file(&path).expect("float wav should decode");
        let _ = std::fs::remove_file(&path);

        assert_eq!(
            decoded.channels[0],
            vec![0.0, 0.0, 0.0, 0.0, 1000.0, -1000.0, 0.5, -2.5]
        );
        assert_eq!(decoded.mono_mix, decoded.channels[0]);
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
            "tempo_gapless_mp3_test_{}.mp3",
            std::process::id()
        ));
        std::fs::write(&path, &mp3).unwrap();

        let probed = AudioData::probe_duration(&path)
            .expect("mp3 should probe")
            .expect("xing mp3 should report duration");
        let decoded = AudioData::decode_file(&path).expect("mp3 should decode");
        let _ = std::fs::remove_file(&path);

        assert_eq!(decoded.sample_rate, 44_100);
        assert_eq!(decoded.frame_count(), 1780);
        assert!((probed - decoded.duration_seconds()).abs() < 1e-6);
    }
}
