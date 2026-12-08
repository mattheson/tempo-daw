//! Offline 24-bit stereo WAV export ([`bounce_snapshot_to_wav`]) reusing the internal
//! `AudioRenderer` on a background worker thread with atomic temp-file staging and cooperative
//! cancellation.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::dsp::{MAX_BLOCK_SIZE, StereoBuffer};
use crate::model::{Project, Tick};

use super::renderer::AudioRenderer;
use super::snapshot::ArrangementSnapshot;

/// Summary returned after an offline `.wav` bounce finishes.
#[derive(Clone, Debug)]
pub struct BounceReport {
    pub path: PathBuf,
    /// Output WAV sample rate in Hz.
    pub sample_rate: u32,
    /// Total stereo sample frames written to disk.
    pub frames: u64,
    /// Maximum post-clamp linear sample amplitude in `[0.0, 1.0]` (not dBFS).
    pub peak_linear: f32,
}

impl BounceReport {
    pub fn duration_seconds(&self) -> f64 {
        self.frames as f64 / self.sample_rate.max(1) as f64
    }
}

/// Choose the default half-open musical bounce range `[start, end)` in [`Tick`]s: the active
/// [`crate::model::LoopRegion`] if enabled and non-empty, otherwise `[Tick::ZERO, latest_end)`
/// preferring audio clips.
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

/// Render the half-open output-frame interval `[start_sample, end_sample)` from a pre-compiled
/// [`ArrangementSnapshot`] to a 24-bit little-endian stereo PCM WAV file at `path`.
///
/// # Thread Contract
/// Runs on a background worker thread (performs blocking file I/O and allocation; never call on
/// the RT audio thread). Reuses `AudioRenderer::render_block` so offline output matches realtime
/// playback, cooperatively checks `cancel` (`Ordering::Acquire`) each block, stages into a unique
/// sibling temp file removed on error/cancellation, and enforces the 4 GiB RIFF WAV limit.
pub fn bounce_snapshot_to_wav(
    snapshot: &ArrangementSnapshot,
    start_sample: u64,
    end_sample: u64,
    path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<BounceReport, String> {
    let is_cancelled = || cancel.is_some_and(|c| c.load(Ordering::Acquire));
    if is_cancelled() {
        return Err("bounce cancelled".to_string());
    }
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

    // Stage into an exclusively created unique sibling file and rename only after flushing
    // so failed or concurrent exports never clobber existing `.tmp` files or corrupt `path`.
    let (file, mut tmp_guard) = create_unique_temp_file(path)?;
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
        if is_cancelled() {
            drop(writer);
            return Err("bounce cancelled".to_string());
        }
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
    drop(writer);

    if is_cancelled() {
        return Err("bounce cancelled".to_string());
    }

    std::fs::rename(tmp_guard.path(), path)
        .map_err(|e| format!("failed to finalize {}: {e}", path.display()))?;
    tmp_guard.disarm();

    Ok(BounceReport {
        path: path.to_path_buf(),
        sample_rate,
        frames: total_frames,
        peak_linear,
    })
}

/// RAII guard that removes the staged sibling temporary file on drop unless
/// [`TempFileGuard::disarm`] was called after atomic `rename`.
struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn path(&self) -> &Path {
        self.path.as_deref().expect("temp file guard still armed")
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn create_unique_temp_file(dest: &Path) -> Result<(File, TempFileGuard), String> {
    static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let base_name = dest
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| OsString::from("tempo-bounce.wav"));

    for _ in 0..64 {
        let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut name = OsString::from(".");
        name.push(&base_name);
        name.push(format!(".{pid}-{seq}.tmp"));
        let candidate = dest.with_file_name(name);

        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                return Ok((
                    file,
                    TempFileGuard {
                        path: Some(candidate),
                    },
                ));
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!("failed to create {}: {err}", candidate.display()));
            }
        }
    }
    Err(format!(
        "failed to allocate unique temp file for {}",
        dest.display()
    ))
}

/// Quantize a linear sample in `[-1.0, 1.0]` to symmetric signed 24-bit PCM (`[-(2^23 - 1), 2^23 - 1]`).
#[inline]
fn float_to_i24(sample: f32) -> i32 {
    const MAX_I24: f32 = 8_388_607.0; // 2^23 - 1
    (sample.clamp(-1.0, 1.0) * MAX_I24).round() as i32
}

/// Write a standard 44-byte RIFF/WAVE uncompressed PCM header (`fmt ` size 16, format tag `1`).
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

    use crate::model::{AssetStore, AudioData, ColorRgb};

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
        let snapshot = ArrangementSnapshot::from_project(&project, &assets, sr);
        let end_sample = project.tempo.tick_to_samples(Tick::from_beats(0.5), sr);
        let report = bounce_snapshot_to_wav(&snapshot, 0, end_sample, &out_path, None)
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

    #[test]
    fn bounce_preserves_existing_tmp_file_and_handles_concurrent_same_dest() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = AssetStore::new();
        let track_id = project.add_track("Tone", ColorRgb::new(255, 255, 255), 0.8, false);
        let frames = 24_000usize;
        let samples = vec![0.4f32; frames];
        let asset_id = assets.register(Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        }));
        project.add_audio_clip(track_id, "tone.wav", asset_id, Tick::ZERO, Tick::from_beats(1.0));

        let out_path = std::env::temp_dir().join(format!(
            "tempo_bounce_concurrent_{}.wav",
            std::process::id()
        ));
        let pre_existing_tmp = out_path.with_file_name(format!(
            "{}.tmp",
            out_path.file_name().unwrap().to_string_lossy()
        ));
        std::fs::write(&pre_existing_tmp, b"keep-me").unwrap();

        let snap = Arc::new(ArrangementSnapshot::from_project(&project, &assets, sr));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let s = Arc::clone(&snap);
                let p = out_path.clone();
                std::thread::spawn(move || bounce_snapshot_to_wav(&s, 0, frames as u64, &p, None))
            })
            .collect();
        for h in handles {
            h.join().unwrap().expect("concurrent bounce should succeed");
        }

        // Pre-existing `<dest>.tmp` is untouched and the final WAV decodes cleanly.
        assert_eq!(std::fs::read(&pre_existing_tmp).unwrap(), b"keep-me");
        let decoded = AudioData::decode_file(&out_path).expect("final WAV valid");
        assert_eq!(decoded.frame_count(), frames);

        let _ = std::fs::remove_file(&pre_existing_tmp);
        let _ = std::fs::remove_file(&out_path);
    }

    #[test]
    fn bounce_cancellable_aborts_and_removes_temp_file() {
        let sr = 48_000;
        let mut project = Project::empty(120.0);
        let mut assets = AssetStore::new();
        let track_id = project.add_track("Tone", ColorRgb::new(255, 255, 255), 0.8, false);
        let frames = 48_000usize;
        let samples = vec![0.3f32; frames];
        let asset_id = assets.register(Arc::new(AudioData {
            sample_rate: sr,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        }));
        project.add_audio_clip(track_id, "tone.wav", asset_id, Tick::ZERO, Tick::from_beats(2.0));

        let dir = std::env::temp_dir().join(format!(
            "tempo_bounce_cancel_dir_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out_path = dir.join("cancelled.wav");

        let snap = ArrangementSnapshot::from_project(&project, &assets, sr);
        let cancel = AtomicBool::new(true);
        let err = bounce_snapshot_to_wav(&snap, 0, frames as u64, &out_path, Some(&cancel))
            .expect_err("pre-cancelled bounce should fail");
        assert!(err.contains("cancelled"));
        assert!(!out_path.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // Also test mid-bounce cancellation on a longer export.
        let snap = Arc::new(snap);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let snap_worker = Arc::clone(&snap);
        let out_worker = out_path.clone();
        let handle = std::thread::spawn(move || {
            bounce_snapshot_to_wav(
                &snap_worker,
                0,
                sr as u64 * 600,
                &out_worker,
                Some(&cancel_worker),
            )
        });
        cancel.store(true, Ordering::Release);
        let res = handle.join().unwrap();
        assert!(res.is_err());
        assert!(!out_path.exists());
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "staged .tmp file must be removed on cancellation"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
