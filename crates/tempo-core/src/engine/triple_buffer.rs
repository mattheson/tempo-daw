//! Lock-free SPSC three-slot triple buffer for latest-state-wins handoff.
//!
//! Transfers owned `T: Send` values where the reader ([`TripleBufferRx`]) never allocates, locks,
//! or executes `Drop` on `T`, and the writer ([`TripleBufferTx`]) drops displaced and retired
//! values on the caller's thread.

use std::cell::{Cell, UnsafeCell};
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const DIRTY_BIT: u8 = 0b100;
const SLOT_MASK: u8 = 0b011;

/// Shared 3-slot storage backing a [`TripleBufferTx`] / [`TripleBufferRx`] pair.
///
/// The reader never allocates, locks, or drops `T`.
///
/// Retired values are swapped back into the handoff slot so the writer can reclaim them via
/// [`TripleBufferTx::reclaim`].
struct TripleBuffer<T> {
    slots: [UnsafeCell<Option<T>>; 3],
    /// Low 2 bits hold the handoff slot index (`0..3`).
    ///
    /// `DIRTY_BIT` is set when `published` holds a fresh `Some(T)` not yet pulled by the reader.
    published: AtomicU8,
}

// SAFETY: Accessed strictly through the `!Clone`, `!Sync` SPSC `(TripleBufferTx, TripleBufferRx)`
// pair. At every instant `{writer_slot, published & SLOT_MASK, reader_slot}` is a permutation of
// `{0, 1, 2}`: the writer exclusively touches `slots[writer_slot]` (and touches the previous
// `published` slot only after swapping it into `writer_slot`), while the reader exclusively
// touches `slots[reader_slot]`. Ownership transfers across threads via `Ordering::AcqRel` swaps
// on `published`.
unsafe impl<T: Send> Sync for TripleBuffer<T> {}

/// Write half of a lock-free SPSC triple buffer.
///
/// `!Clone` + `!Sync` + `&mut self` methods statically enforce single-writer access.
///
/// Calling [`TripleBufferTx::publish`] or [`TripleBufferTx::reclaim`] drops displaced or retired
/// `T` values on the caller's thread so the reader never frees memory.
pub struct TripleBufferTx<T> {
    shared: Arc<TripleBuffer<T>>,
    writer_slot: u8,
    pending_reclaim: bool,
    // Keep `TripleBufferTx` `!Sync` so `&TripleBufferTx<T>` cannot be shared across threads.
    _not_sync: PhantomData<Cell<()>>,
}

/// Read half of a lock-free SPSC triple buffer.
///
/// `!Clone` + `!Sync` + `&mut self` methods statically enforce single-reader access.
///
/// Neither [`TripleBufferRx::pull`] nor [`TripleBufferRx::get`] ever allocates, locks, or runs
/// `Drop` on `T`.
///
/// Ensure [`TripleBufferTx`] outlives [`TripleBufferRx`] (or drop `TripleBufferRx` off any RT
/// thread) so the final `Arc` release of the shared slots happens off-RT.
pub struct TripleBufferRx<T> {
    shared: Arc<TripleBuffer<T>>,
    reader_slot: u8,
    // Keep `TripleBufferRx` `!Sync` so `get(&self) -> &T` is sound even when `T: Send + !Sync`.
    _not_sync: PhantomData<Cell<()>>,
}

/// Create a linked lock-free SPSC `(`[`TripleBufferTx`]`, `[`TripleBufferRx`]`)` pair seeded with
/// `initial`.
pub fn triple_buffer<T: Send>(initial: T) -> (TripleBufferTx<T>, TripleBufferRx<T>) {
    let shared = Arc::new(TripleBuffer {
        slots: [
            UnsafeCell::new(None),
            UnsafeCell::new(None),
            UnsafeCell::new(Some(initial)),
        ],
        published: AtomicU8::new(1),
    });
    let tx = TripleBufferTx {
        shared: Arc::clone(&shared),
        writer_slot: 0,
        pending_reclaim: false,
        _not_sync: PhantomData,
    };
    let rx = TripleBufferRx {
        shared,
        reader_slot: 2,
        _not_sync: PhantomData,
    };
    (tx, rx)
}

impl<T: Send> TripleBufferTx<T> {
    /// Publish `value` (latest-state-wins) and immediately drop any displaced or previously
    /// retired value on the caller's thread.
    ///
    /// Synchronizes with the reader via an [`Ordering::AcqRel`] swap on the handoff slot.
    pub fn publish(&mut self, value: T) {
        // SAFETY: `self.writer_slot` is exclusively owned by this `!Clone` `&mut self` writer.
        unsafe {
            *self.shared.slots[self.writer_slot as usize].get() = Some(value);
        }
        let prev = self
            .shared
            .published
            .swap(self.writer_slot | DIRTY_BIT, Ordering::AcqRel);
        self.writer_slot = prev & SLOT_MASK;
        self.pending_reclaim = true;

        // Drop whatever retired or unconsumed value was parked in `prev` on the caller's thread so
        // the reader never frees heap memory.
        // SAFETY: `self.writer_slot` is now exclusively owned by this writer after the `AcqRel` swap.
        unsafe {
            (*self.shared.slots[self.writer_slot as usize].get()).take();
        }
    }

    /// Reclaim and drop the previous value retired by the reader once it has swapped onto the
    /// latest published value.
    ///
    /// Returns `true` if a retired value was freed on the caller's thread.
    ///
    /// Safe to poll periodically even when no new [`TripleBufferTx::publish`] calls occur.
    pub fn reclaim(&mut self) -> bool {
        if !self.pending_reclaim {
            return false;
        }
        // Only reclaim once the reader has consumed the dirty slot (`DIRTY_BIT == 0`).
        // While `DIRTY_BIT == 0`, the reader's `pull()` never writes `published`, so swapping our
        // empty `writer_slot` (with `DIRTY_BIT == 0`) into `published` preserves `DIRTY_BIT == 0`
        // and transfers the retired value exclusively back to this writer.
        if (self.shared.published.load(Ordering::Acquire) & DIRTY_BIT) != 0 {
            return false;
        }
        let prev = self
            .shared
            .published
            .swap(self.writer_slot, Ordering::AcqRel);
        debug_assert_eq!(prev & DIRTY_BIT, 0);
        self.writer_slot = prev & SLOT_MASK;
        self.pending_reclaim = false;

        // SAFETY: `self.writer_slot` is now exclusively owned by this writer, and the `Acquire`
        // load / `AcqRel` swap synchronized with the reader's release of this slot.
        let retired = unsafe { (*self.shared.slots[self.writer_slot as usize].get()).take() };
        retired.is_some()
    }
}

impl<T: Send> TripleBufferRx<T> {
    /// Swap in the latest published value if one is pending (RT-safe: lock-free, zero allocations,
    /// zero drops).
    ///
    /// Returns `true` if a new value became active.
    ///
    /// The retired value is parked in the handoff slot for [`TripleBufferTx::reclaim`] or the next
    /// [`TripleBufferTx::publish`] to drop on the writer's thread.
    pub fn pull(&mut self) -> bool {
        if (self.shared.published.load(Ordering::Acquire) & DIRTY_BIT) != 0 {
            let prev = self
                .shared
                .published
                .swap(self.reader_slot, Ordering::AcqRel);
            self.reader_slot = prev & SLOT_MASK;
            true
        } else {
            false
        }
    }

    /// Borrow the currently active value (RT-safe, lock-free).
    pub fn get(&self) -> &T {
        // SAFETY: `self.reader_slot` is exclusively owned by this `!Clone` reader and always
        // holds `Some(T)` (seeded in `triple_buffer`, and `pull()` only swaps in dirty slots
        // populated with `Some(T)` by `publish()`).
        unsafe {
            (*self.shared.slots[self.reader_slot as usize].get())
                .as_ref()
                .expect("reader slot always holds an active value")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::thread::{self, ThreadId};

    use super::*;

    struct DropTracker {
        id: usize,
        drops: Arc<AtomicUsize>,
        forbidden_thread: Option<ThreadId>,
    }

    impl Drop for DropTracker {
        fn drop(&mut self) {
            if let Some(forbidden) = self.forbidden_thread {
                assert_ne!(
                    thread::current().id(),
                    forbidden,
                    "value {} was dropped on the reader thread!",
                    self.id
                );
            }
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn burst_publish_coalesces_and_reclaims_all_values_on_writer_thread() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mk = |id| DropTracker {
            id,
            drops: Arc::clone(&drops),
            forbidden_thread: None,
        };

        let (mut tx, mut rx) = triple_buffer(mk(0));
        assert_eq!(rx.get().id, 0);
        assert!(!tx.reclaim());
        assert!(!rx.pull());

        // Publish 100 values in one burst before the reader pulls once.
        for i in 1..=100 {
            tx.publish(mk(i));
        }
        // 99 displaced values dropped on publish; #0 is active on reader, #100 is pending.
        assert_eq!(drops.load(Ordering::Relaxed), 99);
        assert!(!tx.reclaim());

        assert!(rx.pull());
        assert_eq!(rx.get().id, 100);
        // Pulling on the reader thread must not drop #0.
        assert_eq!(drops.load(Ordering::Relaxed), 99);

        // Writer reclaims retired #0 promptly without needing another publish.
        assert!(tx.reclaim());
        assert_eq!(drops.load(Ordering::Relaxed), 100);
        assert!(!tx.reclaim());

        // Dropping reader then writer frees the final active value #100.
        drop(rx);
        drop(tx);
        assert_eq!(drops.load(Ordering::Relaxed), 101);
    }

    #[test]
    fn concurrent_spsc_stress_never_drops_on_reader_thread() {
        let drops = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));

        let (mut tx, mut rx) = triple_buffer(DropTracker {
            id: 0,
            drops: Arc::clone(&drops),
            forbidden_thread: None,
        });

        let (tid_tx, tid_rx) = std::sync::mpsc::channel();
        let done_reader = Arc::clone(&done);
        let reader_handle = thread::spawn(move || {
            tid_tx.send(thread::current().id()).unwrap();
            let mut last_seen = 0usize;
            while !done_reader.load(Ordering::Acquire) {
                if rx.pull() {
                    let id = rx.get().id;
                    assert!(id >= last_seen, "value id went backward: {last_seen} -> {id}");
                    last_seen = id;
                }
            }
            let _ = rx.pull();
            rx
        });

        let reader_tid = tid_rx.recv().unwrap();
        let total = 10_000usize;
        for i in 1..=total {
            tx.publish(DropTracker {
                id: i,
                drops: Arc::clone(&drops),
                forbidden_thread: Some(reader_tid),
            });
            if i % 16 == 0 {
                let _ = tx.reclaim();
            }
        }

        done.store(true, Ordering::Release);
        let rx = reader_handle.join().expect("reader thread panicked");
        drop(rx);
        drop(tx);
        assert_eq!(drops.load(Ordering::Relaxed), total + 1);
    }

    #[test]
    fn endpoints_are_send_for_send_not_sync_types() {
        fn assert_send<T: Send>() {}
        assert_send::<TripleBufferTx<Cell<u32>>>();
        assert_send::<TripleBufferRx<Cell<u32>>>();
    }
}
