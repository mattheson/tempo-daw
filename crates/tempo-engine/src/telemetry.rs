use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

pub const MAX_METER_TRACKS: usize = 128;

const DIRTY_BIT: u8 = 0b100;
const SLOT_MASK: u8 = 0b011;

/// Consistent playback clock snapshot published by the audio thread for 120 Hz UI interpolation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TransportTelemetry {
    pub playhead_samples: u64,
    /// Monotonic nanoseconds since `AudioHost` startup when `playhead_samples` becomes audible at the DAC.
    pub host_time_ns: u64,
    pub applied_seek_gen: u64,
    /// Tempo (BPM) of the snapshot that produced `playhead_samples`.
    pub bpm: f64,
    /// Continuous samples rendered since the last play/seek (caps backward latency compensation).
    pub rendered_samples: u64,
    /// True once playback has wrapped around `loop_end` since the last play/seek.
    pub has_wrapped_loop: bool,
    pub is_playing: bool,
}

#[derive(Default)]
struct TransportSlot {
    playhead_samples: AtomicU64,
    host_time_ns: AtomicU64,
    applied_seek_gen: AtomicU64,
    bpm_bits: AtomicU64,
    rendered_samples: AtomicU64,
    has_wrapped_loop: AtomicBool,
    is_playing: AtomicBool,
}

impl TransportSlot {
    fn write(&self, value: TransportTelemetry) {
        self.playhead_samples
            .store(value.playhead_samples, Ordering::Relaxed);
        self.host_time_ns
            .store(value.host_time_ns, Ordering::Relaxed);
        self.applied_seek_gen
            .store(value.applied_seek_gen, Ordering::Relaxed);
        self.bpm_bits
            .store(value.bpm.to_bits(), Ordering::Relaxed);
        self.rendered_samples
            .store(value.rendered_samples, Ordering::Relaxed);
        self.has_wrapped_loop
            .store(value.has_wrapped_loop, Ordering::Relaxed);
        self.is_playing
            .store(value.is_playing, Ordering::Relaxed);
    }

    fn read(&self) -> TransportTelemetry {
        TransportTelemetry {
            playhead_samples: self.playhead_samples.load(Ordering::Relaxed),
            host_time_ns: self.host_time_ns.load(Ordering::Relaxed),
            applied_seek_gen: self.applied_seek_gen.load(Ordering::Relaxed),
            bpm: f64::from_bits(self.bpm_bits.load(Ordering::Relaxed)),
            rendered_samples: self.rendered_samples.load(Ordering::Relaxed),
            has_wrapped_loop: self.has_wrapped_loop.load(Ordering::Relaxed),
            is_playing: self.is_playing.load(Ordering::Relaxed),
        }
    }
}

/// Wait-free, single-producer / single-consumer triple buffer for `TransportTelemetry`.
pub struct TransportTripleBuffer {
    slots: [TransportSlot; 3],
    /// Index (`0..=2`) of the latest published slot, with `DIRTY_BIT` set when unread.
    published: AtomicU8,
    /// Slot exclusively owned by the writer (audio thread).
    writer_slot: AtomicU8,
    /// Slot exclusively owned by the reader (UI thread).
    reader_slot: AtomicU8,
}

impl Default for TransportTripleBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl TransportTripleBuffer {
    pub fn new() -> Self {
        Self {
            slots: Default::default(),
            published: AtomicU8::new(1),
            writer_slot: AtomicU8::new(0),
            reader_slot: AtomicU8::new(2),
        }
    }

    /// Publish a fresh snapshot from the single writer (audio thread). Never blocks or allocates.
    pub fn publish(&self, value: TransportTelemetry) {
        let back = self.writer_slot.load(Ordering::Relaxed);
        self.slots[back as usize].write(value);
        let prev = self.published.swap(back | DIRTY_BIT, Ordering::AcqRel);
        self.writer_slot.store(prev & SLOT_MASK, Ordering::Relaxed);
    }

    /// Read the most recent consistent snapshot from the single reader (UI thread).
    pub fn read(&self) -> TransportTelemetry {
        let mut front = self.reader_slot.load(Ordering::Relaxed);
        if (self.published.load(Ordering::Acquire) & DIRTY_BIT) != 0 {
            let prev = self.published.swap(front, Ordering::AcqRel);
            front = prev & SLOT_MASK;
            self.reader_slot.store(front, Ordering::Relaxed);
        }
        self.slots[front as usize].read()
    }
}

/// Raw stereo peak and RMS measurements drained from the audio thread for one UI frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct MeterReading {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
}

/// Lock-free stereo peak-hold + RMS meter slot using non-negative IEEE-754 `fetch_max`.
#[derive(Default)]
pub struct AtomicMeter {
    peak_l: AtomicU32,
    peak_r: AtomicU32,
    rms_l: AtomicU32,
    rms_r: AtomicU32,
}

impl AtomicMeter {
    #[inline]
    fn non_neg_bits(v: f32) -> u32 {
        if v.is_finite() && v > 0.0 {
            v.min(8.0).to_bits()
        } else {
            0
        }
    }

    /// Accumulate a rendered block's stereo peak and RMS from the audio thread.
    #[inline]
    pub fn record(&self, peak_l: f32, peak_r: f32, rms_l: f32, rms_r: f32) {
        self.peak_l
            .fetch_max(Self::non_neg_bits(peak_l), Ordering::Relaxed);
        self.peak_r
            .fetch_max(Self::non_neg_bits(peak_r), Ordering::Relaxed);
        self.rms_l
            .fetch_max(Self::non_neg_bits(rms_l), Ordering::Relaxed);
        self.rms_r
            .fetch_max(Self::non_neg_bits(rms_r), Ordering::Relaxed);
    }

    /// Drain accumulated measurements since the previous UI frame.
    #[inline]
    pub fn take(&self) -> MeterReading {
        MeterReading {
            peak_l: f32::from_bits(self.peak_l.swap(0, Ordering::Relaxed)),
            peak_r: f32::from_bits(self.peak_r.swap(0, Ordering::Relaxed)),
            rms_l: f32::from_bits(self.rms_l.swap(0, Ordering::Relaxed)),
            rms_r: f32::from_bits(self.rms_r.swap(0, Ordering::Relaxed)),
        }
    }
}

/// Shared lock-free audio → UI telemetry hub (transport clock, meters, clip/fault flags).
pub struct Telemetry {
    transport: TransportTripleBuffer,
    track_meters: Box<[AtomicMeter]>,
    master_meter: AtomicMeter,
    clipped: AtomicBool,
    faulted: AtomicBool,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl Telemetry {
    pub fn new() -> Self {
        let track_meters = (0..MAX_METER_TRACKS)
            .map(|_| AtomicMeter::default())
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            transport: TransportTripleBuffer::new(),
            track_meters,
            master_meter: AtomicMeter::default(),
            clipped: AtomicBool::new(false),
            faulted: AtomicBool::new(false),
        }
    }

    #[inline]
    pub(crate) fn publish_transport(&self, snapshot: TransportTelemetry) {
        self.transport.publish(snapshot);
    }

    #[inline]
    pub fn read_transport(&self) -> TransportTelemetry {
        self.transport.read()
    }

    #[inline]
    pub(crate) fn record_track_meter(
        &self,
        track_idx: usize,
        peak_l: f32,
        peak_r: f32,
        rms_l: f32,
        rms_r: f32,
    ) {
        if let Some(m) = self.track_meters.get(track_idx) {
            m.record(peak_l, peak_r, rms_l, rms_r);
        }
    }

    #[inline]
    pub fn take_track_meter(&self, track_idx: usize) -> MeterReading {
        self.track_meters
            .get(track_idx)
            .map(AtomicMeter::take)
            .unwrap_or_default()
    }

    #[inline]
    pub(crate) fn record_master_meter(&self, peak_l: f32, peak_r: f32, rms_l: f32, rms_r: f32) {
        self.master_meter.record(peak_l, peak_r, rms_l, rms_r);
    }

    #[inline]
    pub fn take_master_meter(&self) -> MeterReading {
        self.master_meter.take()
    }

    #[inline]
    pub(crate) fn set_clipped(&self) {
        self.clipped.store(true, Ordering::Relaxed);
    }

    pub fn take_clipped(&self) -> bool {
        self.clipped.swap(false, Ordering::Relaxed)
    }

    pub fn faulted(&self) -> bool {
        self.faulted.load(Ordering::Relaxed)
    }

    pub(crate) fn set_faulted(&self) {
        self.faulted.store(true, Ordering::Relaxed);
    }
}

/// Compute stereo `(peak_l, peak_r, rms_l, rms_r)` over `frames` planar samples.
#[inline]
pub(crate) fn measure_stereo_block(left: &[f32], right: &[f32], frames: usize) -> (f32, f32, f32, f32) {
    if frames == 0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let mut sum_sq_l = 0.0f32;
    let mut sum_sq_r = 0.0f32;
    for i in 0..frames {
        let l = left[i];
        let r = right[i];
        peak_l = peak_l.max(l.abs());
        peak_r = peak_r.max(r.abs());
        sum_sq_l += l * l;
        sum_sq_r += r * r;
    }
    let inv = 1.0 / frames as f32;
    (peak_l, peak_r, (sum_sq_l * inv).sqrt(), (sum_sq_r * inv).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triple_buffer_publishes_latest_consistent_snapshot() {
        let tb = TransportTripleBuffer::new();
        assert_eq!(tb.read(), TransportTelemetry::default());

        let s1 = TransportTelemetry {
            playhead_samples: 1024,
            host_time_ns: 10_000_000,
            applied_seek_gen: 1,
            bpm: 120.0,
            rendered_samples: 1024,
            has_wrapped_loop: false,
            is_playing: true,
        };
        let s2 = TransportTelemetry {
            playhead_samples: 2048,
            host_time_ns: 20_000_000,
            applied_seek_gen: 2,
            bpm: 128.0,
            rendered_samples: 2048,
            has_wrapped_loop: true,
            is_playing: true,
        };
        tb.publish(s1);
        tb.publish(s2);
        assert_eq!(tb.read(), s2);
        // Repeated reads without new publish return the same snapshot.
        assert_eq!(tb.read(), s2);
    }

    #[test]
    fn atomic_meter_tracks_max_and_resets_on_take() {
        let m = AtomicMeter::default();
        m.record(0.25, 0.5, 0.1, 0.2);
        m.record(0.75, 0.3, 0.4, 0.15);
        let r = m.take();
        assert!((r.peak_l - 0.75).abs() < 1e-6);
        assert!((r.peak_r - 0.5).abs() < 1e-6);
        assert!((r.rms_l - 0.4).abs() < 1e-6);
        assert!((r.rms_r - 0.2).abs() < 1e-6);
        let after = m.take();
        assert_eq!(after.peak_l, 0.0);
        assert_eq!(after.peak_r, 0.0);
    }
}
