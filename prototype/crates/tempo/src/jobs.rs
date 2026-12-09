//! Lazily spawned background worker pool for offline bounces and cancellable audio decodes.
//!
//! `jobs` deliberately knows nothing about [`crate::app::AppState`], undo history, or GPU state:
//! callers submit self-contained closures and poll [`JobEvent`] completions on the main thread.
//!
//! # Thread Contract
//!
//! - **Main thread**: owns [`JobRunner`], attaches a platform [`WakeFn`], submits work via
//!   [`JobRunner::submit_bounce`] and [`JobRunner::submit_asset_decode`], drains completions via
//!   [`JobRunner::try_recv`], and joins workers on [`JobRunner::shutdown`].
//! - **Worker pool** (`tempo-worker-N`, 2–4 threads clamped from `available_parallelism`): pops
//!   tasks from a shared channel, isolates panics with `catch_unwind` into `Err(String)`, and
//!   invokes [`WakeFn`] after enqueuing a completion event.
//!
//! # Cancellation Semantics
//!
//! - Pool shutdown sets an `AtomicBool` (`Release`/`Acquire`) and disconnects the task queue;
//!   in-flight tasks observe the flag cooperatively and drop unsent results.
//! - Asset decodes also take a per-job `Arc<AtomicBool>` flag so cancelled hover previews stop
//!   early and suppress both [`JobEvent`] emission and UI wake calls.
//!
//! # Entrypoints
//!
//! - [`JobRunner`], [`JobEvent`], [`WakeFn`]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use tempo_core::{AudioData, BounceReport};

use crate::waveform::{MipPyramid, build_mip_pyramid};

/// Non-blocking callback invoked from worker threads whenever a [`JobEvent`] is queued for the UI thread.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Completion messages sent from worker threads back to the main thread via [`JobRunner::try_recv`].
pub enum JobEvent {
    /// Offline `.wav` export finished or failed/panicked.
    BounceFinished(Result<BounceReport, String>),
    /// Audio file decode and CPU [`MipPyramid`] build finished; `job_id` matches the caller's request.
    AssetDecoded {
        job_id: u64,
        result: Result<(Arc<AudioData>, MipPyramid), String>,
    },
}

type Task = Box<dyn FnOnce() + Send + 'static>;

fn worker_loop(task_rx: Arc<Mutex<Receiver<Task>>>, cancel: Arc<AtomicBool>) {
    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let task = {
            let rx = task_rx.lock().unwrap_or_else(|e| e.into_inner());
            if cancel.load(Ordering::Acquire) {
                break;
            }
            rx.recv().ok()
        };
        let Some(task) = task else {
            break;
        };
        if cancel.load(Ordering::Acquire) {
            break;
        }
        task();
    }
}

/// Main-thread handle to the lazily spawned background worker pool (2–4 threads).
///
/// Delivers [`JobEvent`] completions over a non-blocking queue and invokes [`WakeFn`] from
/// worker threads whenever an event becomes ready.
pub struct JobRunner {
    rx: Receiver<JobEvent>,
    tx: Sender<JobEvent>,
    task_tx: Option<Sender<Task>>,
    task_rx: Arc<Mutex<Receiver<Task>>>,
    workers: Vec<JoinHandle<()>>,
    max_workers: usize,
    cancel: Arc<AtomicBool>,
    waker: WakeFn,
}

impl JobRunner {
    /// Create an idle runner with a no-op waker; worker threads spawn lazily on first submission.
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let (task_tx, task_rx) = mpsc::channel();
        let max_workers = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(2, 4);
        Self {
            rx,
            tx,
            task_tx: Some(task_tx),
            task_rx: Arc::new(Mutex::new(task_rx)),
            workers: Vec::new(),
            max_workers,
            cancel: Arc::new(AtomicBool::new(false)),
            waker: Arc::new(|| {}),
        }
    }

    /// Attach the platform UI wake callback invoked from worker threads on job completion.
    pub fn configure(&mut self, waker: WakeFn) {
        self.waker = waker;
    }

    /// Cooperatively cancel in-flight jobs, disconnect the task queue, and join all workers (idempotent).
    pub fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.task_tx = None;
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }

    fn dispatch<T, F, E>(
        &mut self,
        panic_msg: &'static str,
        job_cancel: Option<Arc<AtomicBool>>,
        work: F,
        wrap: E,
    ) -> Result<(), String>
    where
        F: FnOnce(&AtomicBool) -> Result<T, String> + Send + 'static,
        E: FnOnce(Result<T, String>) -> JobEvent + Send + 'static,
    {
        if self.cancel.load(Ordering::Acquire) || self.task_tx.is_none() {
            return Err("background job runner is shut down".to_string());
        }
        if self.workers.len() < self.max_workers {
            let task_rx = Arc::clone(&self.task_rx);
            let cancel = Arc::clone(&self.cancel);
            let idx = self.workers.len();
            match thread::Builder::new()
                .name(format!("tempo-worker-{idx}"))
                .spawn(move || worker_loop(task_rx, cancel))
            {
                Ok(handle) => self.workers.push(handle),
                Err(err) if self.workers.is_empty() => {
                    return Err(format!("failed to spawn worker thread: {err}"));
                }
                Err(_) => {
                    // Existing workers will still drain the queue.
                }
            }
        }
        let tx = self.tx.clone();
        let cancel = Arc::clone(&self.cancel);
        let waker = Arc::clone(&self.waker);
        let task: Task = Box::new(move || {
            let is_cancelled = || {
                cancel.load(Ordering::Acquire)
                    || job_cancel
                        .as_ref()
                        .is_some_and(|c| c.load(Ordering::Acquire))
            };
            if is_cancelled() {
                return;
            }
            let result = match catch_unwind(AssertUnwindSafe(|| work(&cancel))) {
                Ok(res) => res,
                Err(_) => Err(panic_msg.to_string()),
            };
            if !is_cancelled() && tx.send(wrap(result)).is_ok() {
                waker();
            }
        });
        self.task_tx
            .as_ref()
            .ok_or_else(|| "background job runner is shut down".to_string())?
            .send(task)
            .map_err(|_| "background job runner is shut down".to_string())
    }

    /// Submit an offline WAV bounce job; `job` receives the pool-wide cancellation flag.
    pub fn submit_bounce(
        &mut self,
        job: impl FnOnce(&AtomicBool) -> Result<BounceReport, String> + Send + 'static,
    ) -> Result<(), String> {
        self.dispatch("bounce worker panicked", None, job, JobEvent::BounceFinished)
    }

    /// Decode an audio file and build its CPU [`MipPyramid`] on the worker pool.
    ///
    /// Cooperatively cancels if either `job_cancel` or pool shutdown becomes `true`, suppressing
    /// [`JobEvent::AssetDecoded`] emission and UI wake calls when cancelled.
    pub fn submit_asset_decode(
        &mut self,
        job_id: u64,
        path: PathBuf,
        job_cancel: Arc<AtomicBool>,
    ) -> Result<(), String> {
        let work_cancel = Arc::clone(&job_cancel);
        self.dispatch(
            "audio import worker panicked",
            Some(job_cancel),
            move |pool_cancel| {
                let cancelled = || {
                    pool_cancel.load(Ordering::Acquire) || work_cancel.load(Ordering::Acquire)
                };
                let audio = AudioData::decode_file_cancellable(&path, cancelled)?;
                if cancelled() {
                    return Err("decode cancelled".to_string());
                }
                let peaks = build_mip_pyramid(&audio.mono_mix);
                Ok((Arc::new(audio), peaks))
            },
            move |result| JobEvent::AssetDecoded { job_id, result },
        )
    }

    /// Non-blocking poll for the next completed [`JobEvent`]; call on the main thread.
    pub fn try_recv(&mut self) -> Option<JobEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for JobRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn worker_pool_executes_jobs_and_recovers_from_panics() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_clone = Arc::clone(&wakes);
        let mut runner = JobRunner::new();
        runner.configure(Arc::new(move || {
            wakes_clone.fetch_add(1, Ordering::AcqRel);
        }));

        runner
            .submit_bounce(|_| panic!("simulated worker panic"))
            .unwrap();
        runner
            .submit_bounce(|_| {
                Ok(BounceReport {
                    path: PathBuf::from("test.wav"),
                    sample_rate: 48_000,
                    frames: 48_000,
                    peak_linear: 0.5,
                })
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_err = false;
        let mut saw_ok = false;
        while !(saw_err && saw_ok) && Instant::now() < deadline {
            if let Some(JobEvent::BounceFinished(res)) = runner.try_recv() {
                match res {
                    Ok(report) => {
                        assert_eq!(report.frames, 48_000);
                        saw_ok = true;
                    }
                    Err(msg) => {
                        assert!(msg.contains("panicked"));
                        saw_err = true;
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }

        assert!(saw_err);
        assert!(saw_ok);
        assert_eq!(wakes.load(Ordering::Acquire), 2);
    }

    #[test]
    fn shutdown_cancels_in_flight_bounce_and_joins_cleanly() {
        let started = Arc::new(AtomicBool::new(false));
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let started_w = Arc::clone(&started);
        let saw_cancel_w = Arc::clone(&saw_cancel);

        let mut runner = JobRunner::new();
        runner
            .submit_bounce(move |cancel| {
                started_w.store(true, Ordering::Release);
                while !cancel.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(2));
                }
                saw_cancel_w.store(true, Ordering::Release);
                Err("bounce cancelled".to_string())
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        while !started.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(started.load(Ordering::Acquire));

        runner.shutdown();
        // Second call must be an idempotent no-op.
        runner.shutdown();
        assert!(saw_cancel.load(Ordering::Acquire));

        // Submitting new jobs after shutdown returns Err instead of stranding state.
        assert!(runner.submit_bounce(|_| Err("never".to_string())).is_err());
        assert!(
            runner
                .submit_asset_decode(1, PathBuf::from("x.wav"), Arc::new(AtomicBool::new(false)))
                .is_err()
        );
    }

    #[test]
    fn cancelled_asset_decode_does_not_wake_or_emit_event() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_clone = Arc::clone(&wakes);
        let mut runner = JobRunner::new();
        runner.configure(Arc::new(move || {
            wakes_clone.fetch_add(1, Ordering::AcqRel);
        }));

        let cancel = Arc::new(AtomicBool::new(true));
        runner
            .submit_asset_decode(42, PathBuf::from("/nonexistent/cancelled.wav"), cancel)
            .unwrap();
        // Run a sentinel bounce right after to ensure the worker finished processing job 42.
        runner
            .submit_bounce(|_| Err("sentinel".to_string()))
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_sentinel = false;
        while !saw_sentinel && Instant::now() < deadline {
            match runner.try_recv() {
                Some(JobEvent::BounceFinished(_)) => saw_sentinel = true,
                Some(JobEvent::AssetDecoded { job_id, .. }) => {
                    panic!("cancelled job {job_id} should not emit an event");
                }
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(saw_sentinel);
        assert_eq!(wakes.load(Ordering::Acquire), 1);
    }
}
