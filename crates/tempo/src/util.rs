//! Small general-purpose utilities shared across Tempo.

use std::future::Future;
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Wake, Waker};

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
