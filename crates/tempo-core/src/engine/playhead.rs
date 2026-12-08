//! Hardware-independent, latency-compensated playhead estimator ([`PlayheadEstimator`]) that
//! replays DAC-timed [`AudibleSlice`]s to report the currently audible musical [`Tick`].

use std::collections::VecDeque;

use crate::model::{TempoMap, Tick};

use super::engine::TransportCommand;
use super::telemetry::{AudibleSlice, TransportTelemetry};

/// Cap forward extrapolation between late audio callbacks (seconds) to prevent runaway drift on
/// audio stalls.
pub(crate) const MAX_EXTRAPOLATION_SEC: f64 = 0.03;
/// Cap backward latency compensation (nanoseconds) against broken or virtual driver timestamps.
pub(crate) const MAX_OUTPUT_LATENCY_NS: u64 = 500_000_000;
const MAX_QUEUED_SLICES: usize = 2048;

/// Pure, hardware-independent playhead estimator that replays timestamped [`AudibleSlice`]s
/// emitted by the RT audio thread to report the exact musical [`Tick`] audible at the DAC.
///
/// # Thread Contract
/// Main / control thread only; fed via [`super::telemetry::Telemetry::drain_audible_slices`].
///
/// Because each [`AudibleSlice`] records the monotonic sample span and BPM actually rendered for
/// its half-open DAC interval `[start_ns, end_ns)`, loop wraps, live loop edits/toggles, live BPM
/// changes, and output latencies exceeding the loop length are tracked directly without backward
/// loop inversion.
pub struct PlayheadEstimator {
    sample_rate: u32,
    slices: VecDeque<AudibleSlice>,
    /// Most recently expired slice, retained to bridge sub-ms callback gaps and bound brief
    /// forward extrapolation (up to [`MAX_EXTRAPOLATION_SEC`]) when a callback arrives late.
    last_slice: Option<AudibleSlice>,
    last_tick: Tick,
    /// When the previous frame extrapolated past `last_slice.end_ns`, stores `(end_sample, bpm)`
    /// so continuous catch-up suppresses backward pullback without interfering with loop wraps.
    extrapolated_from: Option<(u64, f64)>,
}

impl PlayheadEstimator {
    /// Create a playhead estimator for output device rate `sample_rate` Hz (clamped to `>= 1`).
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            slices: VecDeque::with_capacity(64),
            last_slice: None,
            last_tick: Tick::ZERO,
            extrapolated_from: None,
        }
    }

    /// Reset queued slices and immediately anchor the estimated playhead at `tick`.
    pub fn on_seek(&mut self, tick: Tick) {
        self.slices.clear();
        self.last_slice = None;
        self.extrapolated_from = None;
        self.last_tick = tick;
    }

    /// Clear queued slices from any prior play cycle before fresh slices arrive.
    pub fn on_play(&mut self) {
        self.slices.clear();
        self.last_slice = None;
        self.extrapolated_from = None;
    }

    /// Queue one rendered [`AudibleSlice`] if it matches the active `(seek_gen, play_gen)`.
    ///
    /// Discards superseded future-stamped slices if output latency drops suddenly (e.g. Bluetooth
    /// switching to built-in speakers).
    pub fn ingest_slice(&mut self, slice: AudibleSlice, transport_cmd: TransportCommand) {
        if slice.seek_gen != transport_cmd.seek_gen
            || slice.play_gen != transport_cmd.play_gen
            || slice.frames == 0
            || slice.end_ns <= slice.start_ns
        {
            return;
        }
        // If output latency suddenly drops (e.g. Bluetooth → built-in speakers), discard
        // future-stamped slices from the higher-latency schedule so the new timeline takes over.
        while self
            .slices
            .back()
            .is_some_and(|back| back.start_ns >= slice.start_ns)
        {
            self.slices.pop_back();
        }
        if self.slices.len() >= MAX_QUEUED_SLICES {
            self.slices.pop_front();
        }
        self.slices.push_back(slice);
    }

    #[inline]
    fn sample_to_tick(&self, sample_f: f64, bpm: f64, fallback: &TempoMap) -> Tick {
        let tempo = if bpm > 0.0 && bpm.is_finite() {
            TempoMap::constant(bpm)
        } else {
            TempoMap::constant(fallback.bpm)
        };
        tempo.seconds_to_tick(sample_f.max(0.0) / self.sample_rate as f64)
    }

    /// Estimate the musical [`Tick`] (`960_000` PPQN) audible at `now_ns` (monotonic nanoseconds
    /// since [`super::host::AudioHost`] startup), reconciling pending seeks, paused state, queued
    /// [`AudibleSlice`]s, brief late-callback extrapolation, and ring-overflow fallback.
    pub fn estimate_tick(
        &mut self,
        snap: TransportTelemetry,
        now_ns: u64,
        transport_cmd: TransportCommand,
        tempo: &TempoMap,
    ) -> Tick {
        // Seek not yet acknowledged by the audio thread: show target immediately.
        if snap.applied_seek_gen != transport_cmd.seek_gen {
            self.slices.clear();
            self.last_slice = None;
            self.extrapolated_from = None;
            self.last_tick = transport_cmd.seek_tick;
            return transport_cmd.seek_tick;
        }

        // Paused: follow the audio thread's authoritative paused sample position.
        if !transport_cmd.playing {
            self.slices.clear();
            self.last_slice = None;
            self.extrapolated_from = None;
            let tick = self.sample_to_tick(snap.playhead_samples as f64, snap.bpm, tempo);
            self.last_tick = tick;
            return tick;
        }

        // Play command not yet acknowledged by the audio thread: hold steady until slices start.
        if !snap.is_playing || snap.applied_play_gen != transport_cmd.play_gen {
            return self.last_tick;
        }

        // Discard slices that finished playing before `now_ns`, remembering the latest expired one.
        while let Some(&front) = self.slices.front() {
            if front.end_ns <= now_ns {
                self.last_slice = self.slices.pop_front();
            } else {
                break;
            }
        }

        if let Some(&front) = self.slices.front() {
            if now_ns >= front.start_ns {
                let span_ns = (front.end_ns - front.start_ns) as f64;
                let frac = ((now_ns - front.start_ns) as f64 / span_ns).clamp(0.0, 1.0);
                let sample_f = front.start_sample as f64 + frac * front.frames as f64;
                let candidate = self.sample_to_tick(sample_f, front.bpm, tempo);

                if let Some((extrap_end, extrap_bpm)) = self.extrapolated_from {
                    let continuous = front.start_sample == extrap_end
                        && (front.bpm - extrap_bpm).abs() < 1e-6;
                    if continuous && candidate < self.last_tick {
                        return self.last_tick;
                    }
                    self.extrapolated_from = None;
                }
                self.last_tick = candidate;
                return self.last_tick;
            }

            // `now_ns < front.start_ns`: either a tiny sub-ms gap between callbacks or initial
            // output latency before the first sample reaches the DAC.
            if let Some(last) = self.last_slice {
                let end_sample = last.start_sample.saturating_add(last.frames as u64);
                if self.extrapolated_from.is_some()
                    && front.start_sample == end_sample
                    && (front.bpm - last.bpm).abs() < 1e-6
                {
                    return self.last_tick;
                }
                self.extrapolated_from = None;
                self.last_tick = self.sample_to_tick(end_sample as f64, last.bpm, tempo);
                return self.last_tick;
            }

            // Initial latency before playback reaches the DAC: park cleanly at the first slice start.
            self.extrapolated_from = None;
            self.last_tick = self.sample_to_tick(front.start_sample as f64, front.bpm, tempo);
            return self.last_tick;
        }

        // No queued slices cover `now_ns`.
        if let Some(last) = self.last_slice {
            // If the UI paused polling long enough for the SPSC ring to overflow (audio kept
            // publishing newer `snap.host_time_ns` well past `last.end_ns`), snap to the fresher
            // triple-buffered snapshot for this frame until new slices arrive.
            const RING_OVERFLOW_THRESHOLD_NS: u64 = 100_000_000;
            if snap.host_time_ns > last.end_ns.saturating_add(RING_OVERFLOW_THRESHOLD_NS) {
                self.last_slice = None;
                self.extrapolated_from = None;
                self.last_tick =
                    self.sample_to_tick(snap.playhead_samples as f64, snap.bpm, tempo);
                return self.last_tick;
            }

            // Audio callback is slightly late: extrapolate forward from `last.end_sample` up to 30 ms.
            let end_sample = last.start_sample.saturating_add(last.frames as u64);
            let late_sec =
                (now_ns.saturating_sub(last.end_ns) as f64 * 1e-9).min(MAX_EXTRAPOLATION_SEC);
            let sample_f = end_sample as f64 + late_sec * self.sample_rate as f64;
            let candidate = self.sample_to_tick(sample_f, last.bpm, tempo);
            self.extrapolated_from = Some((end_sample, last.bpm));
            if candidate > self.last_tick {
                self.last_tick = candidate;
            }
            return self.last_tick;
        }

        // Fallback when no timed slices have been pushed yet.
        self.last_tick = self.sample_to_tick(snap.playhead_samples as f64, snap.bpm, tempo);
        self.last_tick
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::dsp::{MAX_BLOCK_SIZE, StereoBuffer};
    use crate::model::{AssetStore, Project};

    use super::*;
    use super::super::engine::AudioEngine;
    use super::super::snapshot::ArrangementSnapshot;
    use super::super::telemetry::Telemetry;
    use super::super::triple_buffer::{TripleBufferRx, TripleBufferTx, triple_buffer};

    const SR: u32 = 48_000;
    const MS: u64 = 1_000_000;

    fn ns_for_frames(frames: u64) -> u64 {
        ((frames as u128 * 1_000_000_000) / SR as u128) as u64
    }

    struct PlayheadRig {
        engine: AudioEngine,
        snapshot_tx: TripleBufferTx<ArrangementSnapshot>,
        cmd_tx: TripleBufferTx<TransportCommand>,
        transport_rx: TripleBufferRx<TransportTelemetry>,
        telemetry: Arc<Telemetry>,
        est: PlayheadEstimator,
        buf: StereoBuffer,
    }

    impl PlayheadRig {
        fn new(project: &Project, assets: &AssetStore) -> Self {
            let (snapshot_tx, snapshot_rx) =
                triple_buffer(ArrangementSnapshot::from_project(project, assets, SR));
            let (cmd_tx, cmd_rx) = triple_buffer(TransportCommand::default());
            let (transport_tx, transport_rx) = triple_buffer(TransportTelemetry::default());
            let telemetry = Arc::new(Telemetry::new());
            let engine = AudioEngine::new(
                SR,
                snapshot_rx,
                cmd_rx,
                transport_tx,
                Arc::clone(&telemetry),
            );
            Self {
                engine,
                snapshot_tx,
                cmd_tx,
                transport_rx,
                telemetry,
                est: PlayheadEstimator::new(SR),
                buf: StereoBuffer::new(),
            }
        }

        fn process_callback(&mut self, total_frames: usize, cb_audible_start_ns: u64) {
            let mut offset = 0usize;
            while offset < total_frames {
                let chunk = MAX_BLOCK_SIZE.min(total_frames - offset);
                let chunk_start_ns = cb_audible_start_ns + ns_for_frames(offset as u64);
                self.engine.process_timed(&mut self.buf, chunk, chunk_start_ns);
                offset += chunk;
            }
            self.engine
                .publish_transport(cb_audible_start_ns + ns_for_frames(total_frames as u64));
        }

        fn estimate(&mut self, now_ns: u64, cmd: TransportCommand, tempo: &TempoMap) -> Tick {
            let est = &mut self.est;
            self.telemetry
                .drain_audible_slices(|s| est.ingest_slice(s, cmd));
            let _ = self.transport_rx.pull();
            let snap = *self.transport_rx.get();
            self.est.estimate_tick(snap, now_ns, cmd, tempo)
        }
    }

    #[test]
    fn output_latency_parks_playhead_at_start_until_audio_reaches_dac() {
        let project = Project::empty(120.0);
        let assets = AssetStore::new();
        let mut rig = PlayheadRig::new(&project, &assets);

        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        rig.cmd_tx.publish(cmd);
        rig.est.on_seek(Tick::ZERO);
        rig.est.on_play();

        // Simulate 150 ms AirPods output latency + 512-frame callbacks.
        let latency_ns = 150 * MS;
        let block = 512usize;

        // First callback at t = 100 ms renders samples 0..512 (audible at t = 250..260.67 ms).
        rig.process_callback(block, 100 * MS + latency_ns);

        // At t = 105 ms (145 ms before sound reaches DAC), playhead stays cleanly at 0.
        assert_eq!(rig.estimate(105 * MS, cmd, &project.tempo), Tick::ZERO);

        // Pump 250 ms of callbacks (up to t = 350 ms); audible audio at t = 350 ms is 100 ms = 0.2 beats.
        let mut rendered = block as u64;
        while rendered < 12_288 {
            let cb_time_ns = 100 * MS + ns_for_frames(rendered);
            rig.process_callback(block, cb_time_ns + latency_ns);
            rendered += block as u64;
        }

        let tick = rig.estimate(350 * MS, cmd, &project.tempo);
        assert!(
            (tick.to_beats() - 0.2).abs() < 0.002,
            "expected 0.2 beats audible, got {}",
            tick.to_beats()
        );
    }

    #[test]
    fn micro_loop_with_high_output_latency_never_wraps_backward_at_startup_and_wraps_on_time() {
        let mut project = Project::empty(120.0);
        // 200 ms micro-loop [0, 0.4 beats) = [0, 9,600 samples) with 250 ms Bluetooth latency.
        project.loop_region.start = Tick::ZERO;
        project.loop_region.end = Tick::from_beats(0.4);
        project.loop_region.enabled = true;
        let assets = AssetStore::new();
        let mut rig = PlayheadRig::new(&project, &assets);

        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        rig.cmd_tx.publish(cmd);
        rig.est.on_seek(Tick::ZERO);
        rig.est.on_play();

        let latency_ns = 250 * MS;
        let block = 480usize; // 10 ms blocks
        let mut rendered = 0u64;
        for _ in 0..50 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        // At t = 210 ms, audio thread already wrapped once, yet first sample hits DAC at t = 250 ms.
        assert_eq!(rig.estimate(210 * MS, cmd, &project.tempo), Tick::ZERO);
        // At t = 350 ms (100 ms audible = 0.2 beats).
        let t_mid = rig.estimate(350 * MS, cmd, &project.tempo);
        assert!(
            (t_mid.to_beats() - 0.2).abs() < 0.002,
            "expected 0.2 beats audible, got {}",
            t_mid.to_beats()
        );
        // At t = 460 ms (210 ms audible = 10 ms past first wrap = 0.02 beats).
        let t_wrap = rig.estimate(460 * MS, cmd, &project.tempo);
        assert!(
            (t_wrap.to_beats() - 0.02).abs() < 0.002,
            "expected 0.02 beats audible after wrap, got {}",
            t_wrap.to_beats()
        );
    }

    #[test]
    fn starting_before_micro_loop_with_latency_exceeding_loop_len_never_teleports() {
        // Micro-loop [1.0, 1.4 beats) = [500 ms, 700 ms) (200 ms loop) with 250 ms Bluetooth latency,
        // starting from Tick::ZERO.
        let mut project = Project::empty(120.0);
        project.loop_region.start = Tick::from_beats(1.0);
        project.loop_region.end = Tick::from_beats(1.4);
        project.loop_region.enabled = true;
        let assets = AssetStore::new();
        let mut rig = PlayheadRig::new(&project, &assets);

        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        rig.cmd_tx.publish(cmd);
        rig.est.on_seek(Tick::ZERO);
        rig.est.on_play();

        let latency_ns = 250 * MS;
        let block = 480usize; // 10 ms blocks
        let mut rendered = 0u64;
        // Render 800 ms (audio thread enters loop at 500 ms and wraps at 700 ms).
        for _ in 0..80 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        // At t = 701 ms, the audio thread ALREADY wrapped at 700 ms, yet audible audio at the DAC
        // is at 701 - 250 = 451 ms = 0.902 beats (still BEFORE loop_start = 1.0!).
        let t_pre_loop = rig.estimate(701 * MS, cmd, &project.tempo);
        assert!(
            (t_pre_loop.to_beats() - 0.902).abs() < 0.002,
            "expected pre-loop 0.902 beats (no teleport), got {}",
            t_pre_loop.to_beats()
        );

        // At t = 760 ms, audible audio is 510 ms = 1.02 beats (just entered loop linearly).
        let t_in_loop = rig.estimate(760 * MS, cmd, &project.tempo);
        assert!(
            (t_in_loop.to_beats() - 1.02).abs() < 0.002,
            "expected 1.02 beats, got {}",
            t_in_loop.to_beats()
        );

        // At t = 960 ms, audible audio is 710 ms -> 10 ms after wrap = 1.02 beats.
        let t_after_wrap = rig.estimate(960 * MS, cmd, &project.tempo);
        assert!(
            (t_after_wrap.to_beats() - 1.02).abs() < 0.002,
            "expected 1.02 beats after wrap, got {}",
            t_after_wrap.to_beats()
        );
    }

    #[test]
    fn shortening_loop_right_after_wrap_never_freezes_playhead() {
        // Play inside [0, 4 beats) (2000 ms), wrap around 4 beats, then immediately shorten
        // loop_region.end to 2 beats (1000 ms). Visual playhead must continue smoothly inside [0, 2).
        let mut project = Project::empty(120.0);
        project.loop_region.start = Tick::ZERO;
        project.loop_region.end = Tick::from_beats(4.0);
        project.loop_region.enabled = true;
        let assets = AssetStore::new();
        let mut rig = PlayheadRig::new(&project, &assets);

        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        rig.cmd_tx.publish(cmd);
        rig.est.on_seek(Tick::ZERO);
        rig.est.on_play();

        let latency_ns = 100 * MS;
        let block = 480usize; // 10 ms blocks
        let mut rendered = 0u64;

        // Render 2020 ms (just wrapped 20 ms past beat 4.0 -> render pos = 0.04 beats).
        for _ in 0..202 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        // At t = 2020 ms, audible position is 1920 ms = 3.84 beats (near old loop_end!).
        let t_before_edit = rig.estimate(2020 * MS, cmd, &project.tempo);
        assert!(
            (t_before_edit.to_beats() - 3.84).abs() < 0.005,
            "expected ~3.84 beats before edit, got {}",
            t_before_edit.to_beats()
        );

        // User shortens loop_end to 2.0 beats while playhead is visually at 3.84 beats!
        project.loop_region.end = Tick::from_beats(2.0);
        rig.snapshot_tx
            .publish(ArrangementSnapshot::from_project(&project, &assets, SR));

        // Render another 500 ms under the shortened loop.
        for _ in 0..50 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        // At t = 2150 ms (50 ms after wrap reached DAC), playhead must be at 0.10 beats (NOT frozen at 3.84!).
        let t_after_wrap = rig.estimate(2150 * MS, cmd, &project.tempo);
        assert!(
            (t_after_wrap.to_beats() - 0.10).abs() < 0.005,
            "playhead froze instead of advancing to 0.10 beats: got {}",
            t_after_wrap.to_beats()
        );

        // At t = 2400 ms (300 ms into new loop), playhead advances smoothly to 0.60 beats.
        let t_later = rig.estimate(2400 * MS, cmd, &project.tempo);
        assert!(
            (t_later.to_beats() - 0.60).abs() < 0.005,
            "expected 0.60 beats, got {}",
            t_later.to_beats()
        );
    }

    #[test]
    fn disabling_loop_right_after_wrap_never_stalls_playhead() {
        // Disabling looping right after a wrap must let visual playhead follow the wrapped audio
        // linearly without stalling until linear playback catches up to the old loop_end.
        let mut project = Project::empty(120.0);
        project.loop_region.start = Tick::ZERO;
        project.loop_region.end = Tick::from_beats(4.0);
        project.loop_region.enabled = true;
        let assets = AssetStore::new();
        let mut rig = PlayheadRig::new(&project, &assets);

        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        rig.cmd_tx.publish(cmd);
        rig.est.on_seek(Tick::ZERO);
        rig.est.on_play();

        let latency_ns = 100 * MS;
        let block = 480usize;
        let mut rendered = 0u64;

        for _ in 0..202 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        // Audible playhead is at 3.84 beats.
        let t_near_end = rig.estimate(2020 * MS, cmd, &project.tempo);
        assert!((t_near_end.to_beats() - 3.84).abs() < 0.005);

        // User disables looping right after the render cursor wrapped.
        project.loop_region.enabled = false;
        rig.snapshot_tx
            .publish(ArrangementSnapshot::from_project(&project, &assets, SR));

        for _ in 0..50 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        let t_resumed = rig.estimate(2300 * MS, cmd, &project.tempo);
        assert!(
            (t_resumed.to_beats() - 0.40).abs() < 0.005,
            "playhead stalled instead of advancing to 0.40 beats: got {}",
            t_resumed.to_beats()
        );
    }

    #[test]
    fn live_bpm_change_with_high_latency_keeps_musical_tick_continuous() {
        let mut project = Project::empty(120.0);
        let assets = AssetStore::new();
        let mut rig = PlayheadRig::new(&project, &assets);

        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        rig.cmd_tx.publish(cmd);
        rig.est.on_seek(Tick::ZERO);
        rig.est.on_play();

        let latency_ns = 150 * MS;
        let block = 480usize; // 10 ms
        let mut rendered = 0u64;

        // Render 500 ms at 120 BPM (= 1.0 beat).
        for _ in 0..50 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        // Change BPM to 240.0 live and render 250 ms more (= +1.0 beat -> 2.0 beats).
        project.tempo.bpm = 240.0;
        rig.snapshot_tx
            .publish(ArrangementSnapshot::from_project(&project, &assets, SR));
        for _ in 0..25 {
            let cb_ns = ns_for_frames(rendered);
            rig.process_callback(block, cb_ns + latency_ns);
            rendered += block as u64;
        }

        // Sample every 10 ms across the audible BPM transition (at t = 650 ms):
        // must be strictly non-decreasing with no jump!
        let mut prev = Tick::ZERO;
        for ms in (150..=900).step_by(10) {
            let t = rig.estimate(ms * MS, cmd, &project.tempo);
            assert!(
                t >= prev,
                "playhead jumped backward at t={ms}ms: {} -> {}",
                prev.to_beats(),
                t.to_beats()
            );
            prev = t;
        }
        assert!(
            (prev.to_beats() - 2.0).abs() < 0.01,
            "expected 2.0 beats after 500ms@120 + 250ms@240, got {}",
            prev.to_beats()
        );
    }

    #[test]
    fn sub_ms_callback_jitter_and_late_extrapolation_stay_monotonic() {
        let tempo = TempoMap::constant(120.0);
        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        let snap = TransportTelemetry {
            playhead_samples: 1440,
            host_time_ns: 130 * MS,
            applied_seek_gen: 1,
            applied_play_gen: 1,
            bpm: 120.0,
            is_playing: true,
        };
        let mut est = PlayheadEstimator::new(SR);
        est.on_seek(Tick::ZERO);
        est.on_play();

        // Slice 0: [100.0, 110.0] ms (samples 0..480)
        // Slice 1: [109.5, 119.5] ms (0.5 ms early overlap, samples 480..960)
        // Slice 2: [120.5, 130.5] ms (1.0 ms late gap, samples 960..1440)
        est.ingest_slice(
            AudibleSlice {
                start_ns: 100 * MS,
                end_ns: 110 * MS,
                start_sample: 0,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            },
            cmd,
        );
        est.ingest_slice(
            AudibleSlice {
                start_ns: 109 * MS + 500_000,
                end_ns: 119 * MS + 500_000,
                start_sample: 480,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            },
            cmd,
        );
        est.ingest_slice(
            AudibleSlice {
                start_ns: 120 * MS + 500_000,
                end_ns: 130 * MS + 500_000,
                start_sample: 960,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            },
            cmd,
        );

        let mut prev = Tick::ZERO;
        for step in 0..=64 {
            let now_ns = 100 * MS + step * 500_000; // 0.5 ms increments up to 132 ms
            let t = est.estimate_tick(snap, now_ns, cmd, &tempo);
            assert!(
                t >= prev,
                "jitter caused backward step at {now_ns}ns: {} -> {}",
                prev.to_beats(),
                t.to_beats()
            );
            prev = t;
        }

        // Now simulate a late callback arriving after 132 ms extrapolation (extrapolated +1.5 ms):
        // Slice 3 arrives late at [133.0, 143.0] ms starting at sample 1440.
        est.ingest_slice(
            AudibleSlice {
                start_ns: 133 * MS,
                end_ns: 143 * MS,
                start_sample: 1440,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            },
            cmd,
        );
        let t_at_133 = est.estimate_tick(snap, 133 * MS, cmd, &tempo);
        assert!(
            t_at_133 >= prev,
            "late callback catch-up pulled playhead backward: {} -> {}",
            prev.to_beats(),
            t_at_133.to_beats()
        );
        let t_at_140 = est.estimate_tick(snap, 140 * MS, cmd, &tempo);
        assert!(t_at_140 > t_at_133);
    }

    #[test]
    fn rapid_pause_play_within_latency_rejects_stale_slices_via_play_gen() {
        let tempo = TempoMap::constant(120.0);
        let mut est = PlayheadEstimator::new(SR);
        est.on_seek(Tick::from_beats(1.0));
        est.on_play();

        let cmd2 = TransportCommand {
            playing: true,
            seek_tick: Tick::from_beats(1.0),
            seek_gen: 1,
            play_gen: 2,
        };
        // Stale slice from play_gen = 1 at beat 8.0 must be ignored.
        est.ingest_slice(
            AudibleSlice {
                start_ns: 100 * MS,
                end_ns: 110 * MS,
                start_sample: 192_000,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            },
            cmd2,
        );
        // Fresh slice from play_gen = 2 at beat 1.0.
        est.ingest_slice(
            AudibleSlice {
                start_ns: 200 * MS,
                end_ns: 210 * MS,
                start_sample: 24_000,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 2,
            },
            cmd2,
        );
        let snap = TransportTelemetry {
            playhead_samples: 24_480,
            host_time_ns: 210 * MS,
            applied_seek_gen: 1,
            applied_play_gen: 2,
            bpm: 120.0,
            is_playing: true,
        };
        let t = est.estimate_tick(snap, 105 * MS, cmd2, &tempo);
        assert_eq!(t, Tick::from_beats(1.0));
    }

    #[test]
    fn sudden_latency_drop_discards_stale_future_slices() {
        let tempo = TempoMap::constant(120.0);
        let cmd = TransportCommand {
            playing: true,
            seek_tick: Tick::ZERO,
            seek_gen: 1,
            play_gen: 1,
        };
        let snap = TransportTelemetry {
            playhead_samples: 960,
            host_time_ns: 130 * MS,
            applied_seek_gen: 1,
            applied_play_gen: 1,
            bpm: 120.0,
            is_playing: true,
        };
        let mut est = PlayheadEstimator::new(SR);
        est.on_seek(Tick::ZERO);
        est.on_play();

        // High-latency slice scheduled far in the future (200 ms latency).
        est.ingest_slice(
            AudibleSlice {
                start_ns: 300 * MS,
                end_ns: 310 * MS,
                start_sample: 0,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            },
            cmd,
        );
        // Output latency drops to 10 ms: newer audio slice arrives with start_ns = 120 ms.
        est.ingest_slice(
            AudibleSlice {
                start_ns: 120 * MS,
                end_ns: 130 * MS,
                start_sample: 480,
                frames: 480,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            },
            cmd,
        );

        let t = est.estimate_tick(snap, 125 * MS, cmd, &tempo);
        // Halfway through 480..960 = 720 samples = 0.03 beats.
        assert!(
            (t.to_beats() - 0.03).abs() < 0.002,
            "expected 0.03 beats after latency drop, got {}",
            t.to_beats()
        );
    }
}
