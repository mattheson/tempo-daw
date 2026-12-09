//! Small general-purpose utilities shared across Tempo.

use std::future::Future;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Wake, Waker};

const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

/// Deterministic 64-bit FNV-1a hasher (fast, non-cryptographic).
pub struct FnvHasher(u64);

impl Default for FnvHasher {
    fn default() -> Self {
        Self(FNV_OFFSET_BASIS)
    }
}

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(FNV_PRIME);
        }
    }
}

/// Compute a deterministic 64-bit FNV-1a hash of `value`.
pub fn fnv1a_hash(value: impl Hash) -> u64 {
    let mut h = FnvHasher::default();
    value.hash(&mut h);
    h.finish()
}

/// Block the current thread until a single [`Future`] resolves.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    struct Signal {
        notified: Mutex<bool>,
        cond: Condvar,
    }
    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            *self.notified.lock().unwrap() = true;
            self.cond.notify_one();
        }
    }

    let signal = Arc::new(Signal {
        notified: Mutex::new(false),
        cond: Condvar::new(),
    });
    let waker = Waker::from(Arc::clone(&signal));
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);

    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => {
                let mut notified = signal.notified.lock().unwrap();
                while !*notified {
                    notified = signal.cond.wait(notified).unwrap();
                }
                *notified = false;
            }
        }
    }
}
