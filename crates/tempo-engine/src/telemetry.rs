use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub const MAX_METER_TRACKS: usize = 128;
/// Power-of-two capacity for the wait-free SPSC audible-slice ring (~2.7 s at 128-frame chunks @
/// 48 kHz, ~1.36 s at 96 kHz — comfortably above `MAX_OUTPUT_LATENCY_NS = 500 ms`).
const AUDIBLE_SLICE_RING_CAP: usize = 1024;
const AUDIBLE_SLICE_RING_MASK: usize = AUDIBLE_SLICE_RING_CAP - 1;

const DIRTY_BIT: u8 = 0b100;
const SLOT_MASK: u8 = 0b011;

/// Consistent transport state snapshot published by the audio thread for pause/seek sync and fallback.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TransportTelemetry {
    pub playhead_samples: u64,
    /// Monotonic nanoseconds since `AudioHost` startup when `playhead_samples` becomes audible at the DAC.
    pub host_time_ns: u64,
    pub applied_seek_gen: u64,
    pub applied_play_gen: u64,
    /// Tempo (BPM) of the snapshot that produced `playhead_samples`.
    pub bpm: f64,
    pub is_playing: bool,
}

#[derive(Default)]
struct TransportSlot {
    playhead_samples: AtomicU64,
    host_time_ns: AtomicU64,
    applied_seek_gen: AtomicU64,
    applied_play_gen: AtomicU64,
    bpm_bits: AtomicU64,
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
        self.applied_play_gen
            .store(value.applied_play_gen, Ordering::Relaxed);
        self.bpm_bits
            .store(value.bpm.to_bits(), Ordering::Relaxed);
        self.is_playing
            .store(value.is_playing, Ordering::Relaxed);
    }

    fn read(&self) -> TransportTelemetry {
        TransportTelemetry {
            playhead_samples: self.playhead_samples.load(Ordering::Relaxed),
            host_time_ns: self.host_time_ns.load(Ordering::Relaxed),
            applied_seek_gen: self.applied_seek_gen.load(Ordering::Relaxed),
            applied_play_gen: self.applied_play_gen.load(Ordering::Relaxed),
            bpm: f64::from_bits(self.bpm_bits.load(Ordering::Relaxed)),
            is_playing: self.is_playing.load(Ordering::Relaxed),
        }
    }
}

/// One monotonic, non-wrapping audio slice rendered by the audio thread, stamped with the
/// host wall-clock interval `[start_ns, end_ns]` during which it is audible at the DAC.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudibleSlice {
    pub start_ns: u64,
    pub end_ns: u64,
    pub start_sample: u64,
    pub frames: u32,
    pub bpm: f64,
    pub seek_gen: u64,
    pub play_gen: u64,
}

#[derive(Default)]
struct AudibleSliceSlot {
    start_ns: AtomicU64,
    end_ns: AtomicU64,
    start_sample: AtomicU64,
    frames: AtomicU32,
    bpm_bits: AtomicU64,
    seek_gen: AtomicU64,
    play_gen: AtomicU64,
}

impl AudibleSliceSlot {
    #[inline]
    fn write(&self, s: AudibleSlice) {
        self.start_ns.store(s.start_ns, Ordering::Relaxed);
        self.end_ns.store(s.end_ns, Ordering::Relaxed);
        self.start_sample.store(s.start_sample, Ordering::Relaxed);
        self.frames.store(s.frames, Ordering::Relaxed);
        self.bpm_bits.store(s.bpm.to_bits(), Ordering::Relaxed);
        self.seek_gen.store(s.seek_gen, Ordering::Relaxed);
        self.play_gen.store(s.play_gen, Ordering::Relaxed);
    }

    #[inline]
    fn read(&self) -> AudibleSlice {
        AudibleSlice {
            start_ns: self.start_ns.load(Ordering::Relaxed),
            end_ns: self.end_ns.load(Ordering::Relaxed),
            start_sample: self.start_sample.load(Ordering::Relaxed),
            frames: self.frames.load(Ordering::Relaxed),
            bpm: f64::from_bits(self.bpm_bits.load(Ordering::Relaxed)),
            seek_gen: self.seek_gen.load(Ordering::Relaxed),
            play_gen: self.play_gen.load(Ordering::Relaxed),
        }
    }
}

#[repr(align(64))]
struct CachePadded<T>(T);

/// Wait-free, allocation-free, single-producer / single-consumer ring of `AudibleSlice`s.
pub struct AudibleSliceRing {
    slots: Box<[AudibleSliceSlot]>,
    head: CachePadded<AtomicUsize>,
    tail: CachePadded<AtomicUsize>,
}

impl Default for AudibleSliceRing {
    fn default() -> Self {
        Self::new()
    }
}

impl AudibleSliceRing {
    pub fn new() -> Self {
        let slots = (0..AUDIBLE_SLICE_RING_CAP)
            .map(|_| AudibleSliceSlot::default())
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            head: CachePadded(AtomicUsize::new(0)),
            tail: CachePadded(AtomicUsize::new(0)),
        }
    }

    /// Push one slice from the audio thread. Returns `false` without blocking if the ring is full.
    #[inline]
    pub fn push(&self, slice: AudibleSlice) -> bool {
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= AUDIBLE_SLICE_RING_CAP {
            return false;
        }
        self.slots[head & AUDIBLE_SLICE_RING_MASK].write(slice);
        self.head.0.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// Drain all currently queued slices in FIFO order on the UI thread.
    #[inline]
    pub fn drain(&self, mut f: impl FnMut(AudibleSlice)) {
        let mut tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        if tail == head {
            return;
        }
        while tail != head {
            let slice = self.slots[tail & AUDIBLE_SLICE_RING_MASK].read();
            tail = tail.wrapping_add(1);
            f(slice);
        }
        self.tail.0.store(tail, Ordering::Release);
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

/// Shared lock-free audio → UI telemetry hub (transport clock, audible slices, meters, clip/fault flags).
pub struct Telemetry {
    transport: TransportTripleBuffer,
    audible_slices: AudibleSliceRing,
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
            audible_slices: AudibleSliceRing::new(),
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
    pub(crate) fn push_audible_slice(&self, slice: AudibleSlice) {
        let _ = self.audible_slices.push(slice);
    }

    #[inline]
    pub fn drain_audible_slices(&self, f: impl FnMut(AudibleSlice)) {
        self.audible_slices.drain(f);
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
            applied_play_gen: 1,
            bpm: 120.0,
            is_playing: true,
        };
        let s2 = TransportTelemetry {
            playhead_samples: 2048,
            host_time_ns: 20_000_000,
            applied_seek_gen: 2,
            applied_play_gen: 2,
            bpm: 128.0,
            is_playing: true,
        };
        tb.publish(s1);
        tb.publish(s2);
        assert_eq!(tb.read(), s2);
        // Repeated reads without new publish return the same snapshot.
        assert_eq!(tb.read(), s2);
    }

    #[test]
    fn audible_slice_ring_preserves_fifo_wraps_and_drops_when_full() {
        let ring = AudibleSliceRing::new();
        for i in 0..AUDIBLE_SLICE_RING_CAP as u64 {
            assert!(ring.push(AudibleSlice {
                start_ns: i * 10,
                end_ns: (i + 1) * 10,
                start_sample: i * 512,
                frames: 512,
                bpm: 120.0,
                seek_gen: 1,
                play_gen: 1,
            }));
        }
        // Full ring drops cleanly without blocking.
        assert!(!ring.push(AudibleSlice {
            start_ns: 999_999,
            end_ns: 1_000_000,
            start_sample: 0,
            frames: 512,
            bpm: 120.0,
            seek_gen: 1,
            play_gen: 1,
        }));

        let mut drained = Vec::new();
        ring.drain(|s| drained.push(s.start_sample));
        assert_eq!(drained.len(), AUDIBLE_SLICE_RING_CAP);
        assert_eq!(drained[0], 0);
        assert_eq!(
            drained[AUDIBLE_SLICE_RING_CAP - 1],
            (AUDIBLE_SLICE_RING_CAP as u64 - 1) * 512
        );

        // Ring works across wraparound after draining.
        assert!(ring.push(AudibleSlice {
            start_ns: 50_000,
            end_ns: 60_000,
            start_sample: 42,
            frames: 64,
            bpm: 135.0,
            seek_gen: 2,
            play_gen: 3,
        }));
        let mut after = Vec::new();
        ring.drain(|s| after.push(s));
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].start_sample, 42);
        assert_eq!(after[0].play_gen, 3);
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
