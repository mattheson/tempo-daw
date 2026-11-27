use std::alloc::{alloc, Layout};
use std::cell::UnsafeCell;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::thread;

// spsc ring buffer implementation for fun

// RingBuffer<T>
//   - new(capacity: usize) -> Self
//   - split(self) -> (Producer<T>, Consumer<T>)
//     Split into producer/consumer halves. Each half can be sent to a different thread.
//
// Producer<T>
//   - push(&mut self, value: T) -> Result<(), T>
//     Try to write a value. Returns Err(value) if the buffer is full.
//     Must NEVER block.
//
// Consumer<T>
//   - pop(&mut self) -> Option<T>
//     Try to read a value. Returns None if the buffer is empty.
//     Must NEVER block.
//
// Internals you'll need:
//   - A fixed-size buffer (Vec<T> or Box<[T]>)
//   - AtomicUsize for write index (owned by Producer)
//   - AtomicUsize for read index (owned by Consumer)
//   - Arc for shared ownership of the buffer between the two halves
//
// Key invariants:
//   - Empty when: read == write
//   - Full when: (write + 1) % capacity == read
//     (this means one slot is always unused — the cost of distinguishing full from empty)
//   - Producer only writes to write index, reads read index
//   - Consumer only writes to read index, reads write index
//   - Memory ordering: Release when advancing your own index, Acquire when reading the other's

pub struct RingBuffer<T>
where
    T: Default,
{
    inner: RingBufferInner<T>,
}

struct RingBufferInner<T>
where
    T: Default,
{
    buf: Box<[UnsafeCell<T>]>,
    read: AtomicUsize,
    write: AtomicUsize,
}

unsafe impl<T: Send> Sync for RingBufferInner<T> where T: Default {}

struct Producer<T>
where
    T: Default,
{
    inner: Arc<RingBufferInner<T>>,
}

impl<T> Producer<T>
where
    T: Default,
{
    fn push(&mut self, value: T) -> Result<(), T> {
        use std::sync::atomic::Ordering;

        let w = self.inner.write.load(Ordering::Relaxed);
        let r = self.inner.read.load(Ordering::Acquire);

        if (w + 1) % self.inner.buf.len() == r {
            Err(value)
        } else {
            let w = (w + 1) % self.inner.buf.len();
            unsafe {
                std::ptr::write(self.inner.buf[w].get(), value);
            }
            self.inner.write.store(w, Ordering::Release);
            Ok(())
        }
    }
}

struct Consumer<T>
where
    T: Default,
{
    inner: Arc<RingBufferInner<T>>,
}

impl<T> Consumer<T>
where
    T: Default,
{
    fn pop(&mut self) -> Option<T> {
        use std::sync::atomic::Ordering;

        let w = self.inner.write.load(Ordering::Acquire);
        let r = self.inner.read.load(Ordering::Relaxed);

        if w == r {
            None
        } else {
            let r = (r + 1) % self.inner.buf.len();
            let v: T = unsafe { std::ptr::read(self.inner.buf[r].get()) };
            self.inner.read.store(r, Ordering::Release);
            Some(v)
        }
    }
}

impl<T> RingBuffer<T>
where
    T: Default,
{
    fn new(capacity: usize) -> Self {
        if capacity < 2 {
            panic!("capacity too small")
        }

        let buf: Box<[UnsafeCell<T>]> = (0..capacity)
            .map(|_| UnsafeCell::new(T::default()))
            .collect();

        Self {
            inner: RingBufferInner {
                buf,
                read: 0.into(),
                write: 0.into(),
            },
        }
    }

    fn split(self) -> (Producer<T>, Consumer<T>) {
        let Self { inner } = self;

        let inner = Arc::new(inner);

        (
            Producer {
                inner: inner.clone(),
            },
            Consumer { inner },
        )
    }
}

fn main() {
    let rb = RingBuffer::<u32>::new(16);
    let (mut producer, mut consumer) = rb.split();

    let writer = thread::spawn(move || {
        for i in 0..10000 {
            while producer.push(i).is_err() {
                // buffer full, spin (fine for a test, not for audio)
            }
        }
    });

    let reader = thread::spawn(move || {
        let mut received = Vec::new();
        while received.len() < 10000 {
            if let Some(val) = consumer.pop() {
                received.push(val);
            }
        }
        println!("received: {:?}", received);
    });

    writer.join().unwrap();
    reader.join().unwrap();
}
