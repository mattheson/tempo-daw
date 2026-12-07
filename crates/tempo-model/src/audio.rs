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
                &FormatOptions::default(),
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
                &FormatOptions::default(),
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
                let left = frame[0];
                if channels.len() == 1 {
                    channels[0].push(left);
                    mono_mix.push(left);
                } else {
                    let right = if ch_count > 1 { frame[1] } else { left };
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
}
