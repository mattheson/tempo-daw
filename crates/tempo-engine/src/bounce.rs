use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use tempo_dsp::{StereoBuffer, MAX_BLOCK_SIZE};
use tempo_model::{AssetStore, Project, Tick};

use crate::renderer::AudioRenderer;
use crate::snapshot::ArrangementSnapshot;

/// Summary returned after an offline `.wav` bounce finishes.
#[derive(Clone, Debug)]
pub struct BounceReport {
    pub path: PathBuf,
    pub sample_rate: u32,
    pub frames: u64,
    pub peak_linear: f32,
}

impl BounceReport {
    pub fn duration_seconds(&self) -> f64 {
        self.frames as f64 / self.sample_rate.max(1) as f64
    }
}

/// Choose the default musical range to bounce: active loop region if enabled,
/// otherwise `0` through the latest audio clip end.
pub fn default_bounce_range(project: &Project) -> Option<(Tick, Tick)> {
    if project.loop_region.enabled && project.loop_region.end > project.loop_region.start {
        return Some((project.loop_region.start, project.loop_region.end));
    }

    let audio_end = project
        .clips
        .iter()
        .filter(|c| c.asset_id.is_some())
        .map(|c| c.end())
        .max();
    let end = audio_end.or_else(|| project.clips.iter().map(|c| c.end()).max())?;
    if end > Tick::ZERO {
        Some((Tick::ZERO, end))
    } else {
        None
    }
}

/// Render `[start_sample, end_sample)` from a pre-compiled `ArrangementSnapshot` to a 24-bit stereo WAV file.
/// Uses the exact same `AudioRenderer::render_block` loop as realtime playback.
pub fn bounce_snapshot_to_wav(
    snapshot: &ArrangementSnapshot,
    start_sample: u64,
    end_sample: u64,
    path: &Path,
) -> Result<BounceReport, String> {
    if end_sample <= start_sample {
        return Err("bounce range is empty".to_string());
    }

    let sample_rate = snapshot.sample_rate.max(1);
    let total_frames = end_sample - start_sample;
    let num_channels: u16 = 2;
    let bytes_per_sample: u16 = 3; // 24-bit signed PCM
    let block_align = num_channels * bytes_per_sample;
    let data_bytes = total_frames
        .checked_mul(block_align as u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n.checked_add(36).is_some())
        .ok_or_else(|| "bounce exceeds 4 GiB RIFF WAV limit".to_string())?;
    let byte_rate = sample_rate
        .checked_mul(block_align as u32)
        .ok_or_else(|| "sample rate overflows WAV byte rate".to_string())?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create export directory: {e}"))?;
        }
    }

    // Write to a sibling temporary path and rename only after flushing so failed exports
    // never leave a truncated WAV at the destination path.
    let tmp_path = temp_bounce_path(path);
    let write_res = (|| -> Result<f32, String> {
        let file = File::create(&tmp_path)
            .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
        let mut writer = BufWriter::new(file);

        write_wav_header(&mut writer, sample_rate, num_channels, 24, byte_rate, data_bytes)
            .map_err(|e| format!("failed to write WAV header: {e}"))?;

        let mut renderer = AudioRenderer::new(sample_rate, snapshot);
        renderer.start_offline(start_sample);

        let mut buf = StereoBuffer::new();
        let mut remaining = total_frames;
        let mut peak_linear = 0.0f32;
        let mut pcm_chunk = [0u8; MAX_BLOCK_SIZE * 6];

        while remaining > 0 {
            let frames = (remaining as usize).min(MAX_BLOCK_SIZE);
            renderer.render_block(snapshot, &mut buf, frames, None);

            let left = buf.left();
            let right = buf.right();
            for i in 0..frames {
                let l = left[i].clamp(-1.0, 1.0);
                let r = right[i].clamp(-1.0, 1.0);
                peak_linear = peak_linear.max(l.abs()).max(r.abs());

                let l24 = float_to_i24(l).to_le_bytes();
                let r24 = float_to_i24(r).to_le_bytes();
                let base = i * 6;
                pcm_chunk[base] = l24[0];
                pcm_chunk[base + 1] = l24[1];
                pcm_chunk[base + 2] = l24[2];
                pcm_chunk[base + 3] = r24[0];
                pcm_chunk[base + 4] = r24[1];
                pcm_chunk[base + 5] = r24[2];
            }

            writer
                .write_all(&pcm_chunk[..frames * 6])
                .map_err(|e| format!("failed to write PCM audio: {e}"))?;
            remaining -= frames as u64;
        }

        writer
            .flush()
            .map_err(|e| format!("failed to flush WAV file: {e}"))?;
        Ok(peak_linear)
    })();

    let peak_linear = match write_res {
        Ok(peak) => peak,
        Err(err) => {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to finalize {}: {err}", path.display()));
    }

    Ok(BounceReport {
        path: path.to_path_buf(),
        sample_rate,
        frames: total_frames,
        peak_linear,
    })
}

fn temp_bounce_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("tempo-bounce.wav"));
    name.push(".tmp");
    path.with_file_name(name)
}

/// Convenience wrapper compiling `project` into an `ArrangementSnapshot` and bouncing `[start, end)`.
pub fn bounce_project_to_wav(
    project: &Project,
    assets: &AssetStore,
    sample_rate: u32,
    start: Tick,
    end: Tick,
    path: &Path,
) -> Result<BounceReport, String> {
    let start_sample = project.tempo.tick_to_samples(start, sample_rate);
    let end_sample = project.tempo.tick_to_samples(end, sample_rate);
    let snapshot = ArrangementSnapshot::from_project(project, assets, sample_rate);
    bounce_snapshot_to_wav(&snapshot, start_sample, end_sample, path)
}

#[inline]
fn float_to_i24(sample: f32) -> i32 {
    const MAX_I24: f32 = 8_388_607.0; // 2^23 - 1
    (sample.clamp(-1.0, 1.0) * MAX_I24).round() as i32
}

fn write_wav_header<W: Write>(
    w: &mut W,
    sample_rate: u32,
    num_channels: u16,
    bits_per_sample: u16,
    byte_rate: u32,
    data_bytes: u32,
) -> std::io::Result<()> {
    let block_align = num_channels * (bits_per_sample / 8);
    let riff_size = data_bytes + 36;

    w.write_all(b"RIFF")?;
    w.write_all(&riff_size.to_le_bytes())?;
    w.write_all(b"WAVE")?;

    w.write_all(b"fmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?; // PCM
    w.write_all(&num_channels.to_le_bytes())?;
    w.write_all(&sample_rate.to_le_bytes())?;
    w.write_all(&byte_rate.to_le_bytes())?;
    w.write_all(&block_align.to_le_bytes())?;
    w.write_all(&bits_per_sample.to_le_bytes())?;

    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tempo_model::{AudioData, ColorRgb};

    use super::*;

    #[test]
    fn bounce_roundtrips_cleanly_through_wav_decoder() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = AssetStore::new();
        let track_id = project.add_track("Tone", ColorRgb::new(255, 255, 255), 0.8, false);

        // 440 Hz stereo sine wave for 0.25s (12,000 samples = 0.5 beats at 120 BPM).
        let frames = 12_000usize;
        let samples: Vec<f32> = (0..frames)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin())
            .collect();
        let asset = Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        let asset_id = assets.register(asset);
        project.add_audio_clip(
            track_id,
            "tone.wav",
            asset_id,
            Tick::ZERO,
            Tick::from_beats(0.5),
        );

        let out_path = std::env::temp_dir().join("tempo_bounce_test.wav");
        let report = bounce_project_to_wav(
            &project,
            &assets,
            sr,
            Tick::ZERO,
            Tick::from_beats(0.5),
            &out_path,
        )
        .expect("bounce should succeed");

        assert_eq!(report.sample_rate, sr);
        assert_eq!(report.frames, frames as u64);
        assert!(report.peak_linear > 0.3 && report.peak_linear <= 1.0);

        // Decode the bounced WAV back with Symphonia to verify header and PCM validity.
        let decoded = AudioData::decode_file(&out_path).expect("bounced WAV should decode cleanly");
        assert_eq!(decoded.sample_rate, sr);
        assert_eq!(decoded.num_channels(), 2);
        assert_eq!(decoded.frame_count(), frames);
        let max_amp = decoded.channels[0]
            .iter()
            .fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!((max_amp - report.peak_linear).abs() < 1e-3);

        let _ = std::fs::remove_file(&out_path);
    }
}
