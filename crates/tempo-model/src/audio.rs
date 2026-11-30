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

        let track_id = track.id;
        let mut sample_rate = track.codec_params.sample_rate;
        let mut decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("failed to initialize decoder: {e}"))?;

        let mut channels: Vec<Vec<f32>> = Vec::new();
        let mut mono_mix: Vec<f32> = Vec::new();
        let mut sample_buf: Option<SampleBuffer<f32>> = None;
        let mut sample_buf_frames: usize = 0;

        loop {
            let packet = match format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => {
                    decoder.reset();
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
                channels.resize_with(ch_count, Vec::new);
            }

            // Reallocate when variable-block-size codecs emit a larger packet than earlier frames.
            let needed_frames = decoded.capacity();
            if sample_buf.is_none() || needed_frames > sample_buf_frames {
                sample_buf = Some(SampleBuffer::<f32>::new(needed_frames as u64, spec));
                sample_buf_frames = needed_frames;
            }
            let buf = sample_buf.as_mut().expect("sample buffer initialized");
            buf.copy_interleaved_ref(decoded);
            let interleaved = buf.samples();
            let inv_ch = 1.0 / ch_count as f32;

            for frame in interleaved.chunks_exact(ch_count) {
                let mut sum = 0.0f32;
                for (ch_idx, &sample) in frame.iter().enumerate() {
                    if ch_idx < channels.len() {
                        channels[ch_idx].push(sample);
                    }
                    sum += sample;
                }
                mono_mix.push(sum * inv_ch);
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
