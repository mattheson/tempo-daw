use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering, fence};

/// Non-zero, misaligned sentinel address stored in `CollectorInner::head` once `Collector` drops.
/// Any `RtBox` or `RtArc` dropped after shutdown observes this sentinel and frees itself directly
/// rather than leaking into an uncollected list.
const CLOSED_SENTINEL: usize = 1;

struct CollectorInner {
    /// Exposed address of the stack head (`0` = empty, `CLOSED_SENTINEL` = shut down).
    /// Stored as `AtomicUsize` with exposed provenance rather than `AtomicPtr` so ABA address
    /// reuse across `collect()` never carries dead allocation provenance in `next`.
    head: AtomicUsize,
}

/// Type-erased intrusive header placed at byte offset 0 of every `BoxNode<T>` and `ArcNode<T>`.
#[repr(C)]
struct NodeHeader {
    next: AtomicUsize,
    drop_fn: unsafe fn(*mut NodeHeader),
    collector: Arc<CollectorInner>,
}

#[repr(C)]
struct BoxNode<T> {
    header: NodeHeader,
    data: T,
}

#[repr(C)]
struct ArcNode<T> {
    header: NodeHeader,
    refcount: AtomicUsize,
    data: T,
}

unsafe fn drop_box_node<T>(ptr: *mut NodeHeader) {
    // SAFETY: `ptr` was created via `Box::into_raw(Box::new(BoxNode<T>))` and `BoxNode<T>` is `#[repr(C)]`
    // with `header` at offset 0. Exclusive ownership was transferred through `queue_drop`.
    unsafe {
        drop(Box::from_raw(ptr as *mut BoxNode<T>));
    }
}

unsafe fn drop_arc_node<T>(ptr: *mut NodeHeader) {
    // SAFETY: `ptr` was created via `Box::into_raw(Box::new(ArcNode<T>))` and `ArcNode<T>` is `#[repr(C)]`
    // with `header` at offset 0. Exclusive ownership was established after refcount reached 0.
    unsafe {
        drop(Box::from_raw(ptr as *mut ArcNode<T>));
    }
}

/// Push `node` onto its collector's lock-free intrusive drop stack without allocating or freeing.
///
/// # Safety
/// - `node` must be a valid pointer to a live `NodeHeader` allocated by `Box::into_raw` with matching `drop_fn`.
/// - The caller must have exclusive ownership of `node` and must never access `node` after calling this.
unsafe fn queue_drop(node: *mut NodeHeader) {
    // SAFETY: Caller transferred exclusive ownership of `node`, so `(*node).collector` keeps
    // `CollectorInner` alive until the CAS succeeds and transfers `node` to `Collector`.
    let collector_ptr: *const CollectorInner = unsafe { Arc::as_ptr(&(*node).collector) };
    let head_atomic = unsafe { &(*collector_ptr).head };
    let node_addr = node.expose_provenance();

    let mut head = head_atomic.load(Ordering::Relaxed);
    loop {
        if head == CLOSED_SENTINEL {
            // Collector has already shut down (audio stream stopped); drop directly to avoid leaking.
            // This is unreachable from our audio thread.
            unsafe {
                let drop_fn = (*node).drop_fn;
                drop_fn(node);
            }
            return;
        }
        unsafe {
            (*node).next.store(head, Ordering::Relaxed);
        }
        match head_atomic.compare_exchange_weak(
            head,
            node_addr,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => {
                // Ownership of `node` (and its `Arc<CollectorInner>`) now belongs to `Collector`.
                // Do not touch `node` or `collector_ptr` after this point.
                return;
            }
            Err(actual) => head = actual,
        }
    }
}

fn drain_list(mut cur: usize) -> usize {
    let mut count = 0;
    while cur != 0 && cur != CLOSED_SENTINEL {
        // SAFETY: Every node on the detached stack exposed its provenance in `queue_drop` and was
        // published with `AcqRel`, synchronized by the `Acquire` swap that detached `cur`.
        // Reconstitute the live pointer and read `next` / `drop_fn` before freeing.
        let ptr = ptr::with_exposed_provenance_mut::<NodeHeader>(cur);
        unsafe {
            let next = (*ptr).next.load(Ordering::Relaxed);
            let drop_fn = (*ptr).drop_fn;
            drop_fn(ptr);
            cur = next;
        }
        count += 1;
    }
    count
}

/// Non-realtime garbage collector that frees retired `RtBox<T>` and `RtArc<T>` allocations off the audio thread.
pub struct Collector {
    inner: Arc<CollectorInner>,
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CollectorInner {
                head: AtomicUsize::new(0),
            }),
        }
    }

    /// Create a clonable handle used to allocate `RtBox` and `RtArc` values tied to this collector.
    pub fn handle(&self) -> GcHandle {
        GcHandle {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Free all retired allocations currently queued by realtime or other threads.
    /// Returns the number of allocations collected.
    pub fn collect(&mut self) -> usize {
        let head = self.inner.head.swap(0, Ordering::Acquire);
        drain_list(head)
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        let head = self.inner.head.swap(CLOSED_SENTINEL, Ordering::AcqRel);
        drain_list(head);
    }
}

/// Lightweight, thread-safe handle for allocating `RtBox<T>` and `RtArc<T>` values tied to a `Collector`.
#[derive(Clone)]
pub struct GcHandle {
    inner: Arc<CollectorInner>,
}

/// Owned heap pointer analogous to `Box<T>` whose `Drop` is realtime-safe.
/// Dropping an `RtBox<T>` links it onto its `Collector`'s lock-free stack instead of calling `free()`.
pub struct RtBox<T> {
    node: NonNull<BoxNode<T>>,
    // Invariant in `T`: prevents shortening `'static` lifetimes before writing via `DerefMut`,
    // since `T::drop` is deferred until `Collector::collect()` runs later.
    _invariant: PhantomData<fn(T) -> T>,
}

// SAFETY: `RtBox<T>` uniquely owns `T` and transfers `T` to `Collector` on drop (enforced by `T: Send + 'static` on `new`).
unsafe impl<T: Send> Send for RtBox<T> {}
unsafe impl<T: Sync> Sync for RtBox<T> {}

impl<T: Send + 'static> RtBox<T> {
    /// Allocate `data` on the heap (call on a non-realtime thread).
    pub fn new(handle: &GcHandle, data: T) -> Self {
        let node = Box::new(BoxNode {
            header: NodeHeader {
                next: AtomicUsize::new(0),
                drop_fn: drop_box_node::<T>,
                collector: Arc::clone(&handle.inner),
            },
            data,
        });
        // SAFETY: `Box::into_raw` always returns a non-null aligned pointer.
        let node = unsafe { NonNull::new_unchecked(Box::into_raw(node)) };
        Self {
            node,
            _invariant: PhantomData,
        }
    }
}

impl<T> Deref for RtBox<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        // SAFETY: `self` exclusively owns `node` for its entire lifetime.
        unsafe { &self.node.as_ref().data }
    }
}

impl<T> DerefMut for RtBox<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: `self` exclusively owns `node` and holds `&mut self`.
        unsafe { &mut self.node.as_mut().data }
    }
}

impl<T: fmt::Debug> fmt::Debug for RtBox<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

impl<T> Drop for RtBox<T> {
    fn drop(&mut self) {
        // SAFETY: `self.node` is a valid `BoxNode<T>` with `NodeHeader` at offset 0 and will never be accessed again.
        unsafe {
            queue_drop(self.node.as_ptr() as *mut NodeHeader);
        }
    }
}

/// Reference-counted heap pointer analogous to `Arc<T>` whose final `Drop` is realtime-safe.
/// When the last `RtArc<T>` drops, it links onto its `Collector`'s lock-free stack instead of calling `free()`.
pub struct RtArc<T> {
    node: NonNull<ArcNode<T>>,
    _invariant: PhantomData<fn(T) -> T>,
}

// SAFETY: Matches `std::sync::Arc<T>`: shared immutable access across threads requires `T: Send + Sync`.
unsafe impl<T: Send + Sync> Send for RtArc<T> {}
unsafe impl<T: Send + Sync> Sync for RtArc<T> {}

impl<T: Send + Sync + 'static> RtArc<T> {
    /// Allocate `data` on the heap with initial refcount 1 (call on a non-realtime thread).
    pub fn new(handle: &GcHandle, data: T) -> Self {
        let node = Box::new(ArcNode {
            header: NodeHeader {
                next: AtomicUsize::new(0),
                drop_fn: drop_arc_node::<T>,
                collector: Arc::clone(&handle.inner),
            },
            refcount: AtomicUsize::new(1),
            data,
        });
        // SAFETY: `Box::into_raw` always returns a non-null aligned pointer.
        let node = unsafe { NonNull::new_unchecked(Box::into_raw(node)) };
        Self {
            node,
            _invariant: PhantomData,
        }
    }
}

impl<T> RtArc<T> {
    #[inline]
    fn inner(&self) -> &ArcNode<T> {
        // SAFETY: While any `RtArc` handle exists, `refcount >= 1` and `ArcNode` stays alive.
        unsafe { self.node.as_ref() }
    }

    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        a.node == b.node
    }
}

impl<T> Clone for RtArc<T> {
    #[inline]
    fn clone(&self) -> Self {
        let prev = self.inner().refcount.fetch_add(1, Ordering::Relaxed);
        if prev > isize::MAX as usize {
            std::process::abort();
        }
        Self {
            node: self.node,
            _invariant: PhantomData,
        }
    }
}

impl<T> Deref for RtArc<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.inner().data
    }
}

impl<T: fmt::Debug> fmt::Debug for RtArc<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

impl<T> Drop for RtArc<T> {
    fn drop(&mut self) {
        if self.inner().refcount.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        // Synchronize with all prior `Release` decrements before transferring sole ownership to the GC.
        fence(Ordering::Acquire);
        // SAFETY: Refcount just reached 0; this thread has sole ownership of `self.node`.
        unsafe {
            queue_drop(self.node.as_ptr() as *mut NodeHeader);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn rt_box_defers_drop_until_collect() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut collector = Collector::new();
        let handle = collector.handle();

        let mut b = RtBox::new(&handle, (42u32, DropCounter(Arc::clone(&drops))));
        assert_eq!(b.0, 42);
        b.0 = 99;
        assert_eq!(b.0, 99);

        drop(b);
        assert_eq!(drops.load(Ordering::Relaxed), 0);

        assert_eq!(collector.collect(), 1);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert_eq!(collector.collect(), 0);
    }

    #[test]
    fn rt_arc_shares_and_defers_final_drop_until_collect() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut collector = Collector::new();
        let handle = collector.handle();

        let a = RtArc::new(&handle, (123u32, DropCounter(Arc::clone(&drops))));
        let b = a.clone();
        assert!(RtArc::ptr_eq(&a, &b));
        assert_eq!(a.0, 123);
        assert_eq!(b.0, 123);

        drop(a);
        assert_eq!(collector.collect(), 0);
        assert_eq!(drops.load(Ordering::Relaxed), 0);

        drop(b);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        assert_eq!(collector.collect(), 1);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn dropping_collector_drains_queued_and_frees_late_drops() {
        let drops = Arc::new(AtomicUsize::new(0));
        let collector = Collector::new();
        let handle = collector.handle();

        let queued = RtBox::new(&handle, DropCounter(Arc::clone(&drops)));
        let late_box = RtBox::new(&handle, DropCounter(Arc::clone(&drops)));
        let late_arc = RtArc::new(&handle, DropCounter(Arc::clone(&drops)));

        drop(queued);
        assert_eq!(drops.load(Ordering::Relaxed), 0);

        // Collector::drop must drain `queued` immediately.
        drop(collector);
        assert_eq!(drops.load(Ordering::Relaxed), 1);

        // Values dropped after Collector closes must free directly without leaking.
        drop(late_box);
        drop(late_arc);
        assert_eq!(drops.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn concurrent_multi_thread_stress_drops_everything_exact_once() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut collector = Collector::new();
        let handle = collector.handle();

        let threads = 8;
        let per_thread = 500;
        let expected = threads * per_thread * 2; // 1 RtBox + 1 RtArc per iteration

        let mut joins = Vec::with_capacity(threads);
        for _ in 0..threads {
            let h = handle.clone();
            let d = Arc::clone(&drops);
            joins.push(std::thread::spawn(move || {
                for _ in 0..per_thread {
                    let b = RtBox::new(&h, DropCounter(Arc::clone(&d)));
                    let a = RtArc::new(&h, DropCounter(Arc::clone(&d)));
                    let a2 = a.clone();
                    drop(b);
                    drop(a);
                    drop(a2);
                }
            }));
        }

        for _ in 0..200 {
            collector.collect();
            std::thread::yield_now();
        }

        for j in joins {
            j.join().unwrap();
        }
        collector.collect();
        drop(collector);

        assert_eq!(drops.load(Ordering::Relaxed), expected);
    }
}
