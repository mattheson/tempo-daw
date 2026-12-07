use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use tempo_engine::BounceReport;
use tempo_model::{AudioAssetId, AudioData};

/// Callback invoked by worker threads whenever a job pushes an event for the UI thread.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Completion messages sent from background worker threads back to `AppState`.
pub enum JobEvent {
    BounceFinished(Result<BounceReport, String>),
    AssetDecoded {
        asset_id: AudioAssetId,
        name: String,
        expand_unknown_duration: bool,
        result: Result<Arc<AudioData>, String>,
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

/// Coordinates background jobs on a small lazily spawned worker pool, delivers completion events,
/// and wakes the UI thread.
pub struct JobRunner {
    rx: Receiver<JobEvent>,
    tx: Sender<JobEvent>,
    task_tx: Option<Sender<Task>>,
    task_rx: Arc<Mutex<Receiver<Task>>>,
    workers: Vec<JoinHandle<()>>,
    max_workers: usize,
    cancel: Arc<AtomicBool>,
    waker: WakeFn,
    pending_imports: usize,
}

impl JobRunner {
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
            pending_imports: 0,
        }
    }

    /// Attach the platform UI wake callback for background worker notifications.
    pub fn configure(&mut self, waker: WakeFn) {
        self.waker = waker;
    }

    pub fn pending_imports(&self) -> usize {
        self.pending_imports
    }

    /// Cooperatively cancel in-flight jobs, disconnect the queue, and join all workers (idempotent).
    pub fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.task_tx = None;
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }

    fn dispatch<T, F, E>(&mut self, panic_msg: &'static str, work: F, wrap: E) -> Result<(), String>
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
            let result = match catch_unwind(AssertUnwindSafe(|| work(&cancel))) {
                Ok(res) => res,
                Err(_) => Err(panic_msg.to_string()),
            };
            if !cancel.load(Ordering::Acquire) && tx.send(wrap(result)).is_ok() {
                waker();
            }
        });
        self.task_tx
            .as_ref()
            .ok_or_else(|| "background job runner is shut down".to_string())?
            .send(task)
            .map_err(|_| "background job runner is shut down".to_string())
    }

    pub fn submit_bounce(
        &mut self,
        job: impl FnOnce(&AtomicBool) -> Result<BounceReport, String> + Send + 'static,
    ) -> Result<(), String> {
        self.dispatch("bounce worker panicked", job, JobEvent::BounceFinished)
    }

    pub fn submit_asset_decode(
        &mut self,
        path: PathBuf,
        name: String,
        asset_id: AudioAssetId,
        expand_unknown_duration: bool,
    ) -> Result<(), String> {
        self.dispatch(
            "audio import worker panicked",
            move |_| AudioData::decode_file(&path).map(Arc::new),
            move |result| JobEvent::AssetDecoded {
                asset_id,
                name,
                expand_unknown_duration,
                result,
            },
        )?;
        self.pending_imports += 1;
        Ok(())
    }

    pub fn try_recv(&mut self) -> Option<JobEvent> {
        let event = self.rx.try_recv().ok()?;
        if matches!(event, JobEvent::AssetDecoded { .. }) {
            self.pending_imports = self.pending_imports.saturating_sub(1);
        }
        Some(event)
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
    fn failed_audio_import_clears_pending_count() {
        let mut runner = JobRunner::new();
        runner
            .submit_asset_decode(
                PathBuf::from("/nonexistent/tempo-missing-test-audio.wav"),
                "missing.wav".to_string(),
                AudioAssetId(99),
                false,
            )
            .unwrap();
        assert_eq!(runner.pending_imports(), 1);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut received = false;
        while !received && Instant::now() < deadline {
            if let Some(JobEvent::AssetDecoded {
                asset_id,
                name,
                result,
                ..
            }) = runner.try_recv()
            {
                assert_eq!(asset_id, AudioAssetId(99));
                assert_eq!(name, "missing.wav");
                assert!(result.is_err());
                received = true;
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }

        assert!(received);
        assert_eq!(runner.pending_imports(), 0);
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
                .submit_asset_decode(
                    PathBuf::from("x.wav"),
                    "x.wav".to_string(),
                    AudioAssetId(1),
                    false,
                )
                .is_err()
        );
        assert_eq!(runner.pending_imports(), 0);
    }
}
