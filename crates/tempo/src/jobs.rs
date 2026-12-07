use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use tempo_engine::BounceReport;
use tempo_model::{AudioAssetId, AudioData};

use crate::waveform::{GpuWaveformAsset, WaveformBuilder};

/// Callback invoked by worker threads whenever a job pushes an event for the UI thread.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Decoded PCM audio paired with an optional GPU waveform mipmap cache built on the worker thread.
pub struct DecodedAudioAsset {
    pub audio: Arc<AudioData>,
    pub gpu_waveform: Option<GpuWaveformAsset>,
}

/// Completion messages sent from background worker threads back to `AppState`.
pub enum JobEvent {
    BounceFinished(Result<BounceReport, String>),
    AssetDecoded {
        asset_id: AudioAssetId,
        name: String,
        expand_unknown_duration: bool,
        result: Result<DecodedAudioAsset, String>,
    },
}

type Task = Box<dyn FnOnce() + Send + 'static>;

struct QueueState {
    tasks: VecDeque<Task>,
    closed: bool,
}

/// Small bounded OS thread pool for CPU- and I/O-bound background DAW jobs.
/// Workers are spawned lazily up to `max_workers` so offline tests and headless runs spawn no threads.
pub struct WorkerPool {
    max_workers: usize,
    workers: Vec<JoinHandle<()>>,
    shared: Arc<(Mutex<QueueState>, Condvar)>,
}

impl WorkerPool {
    pub fn new(max_workers: usize) -> Self {
        Self {
            max_workers: max_workers.max(1),
            workers: Vec::new(),
            shared: Arc::new((
                Mutex::new(QueueState {
                    tasks: VecDeque::new(),
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    pub fn default_bounded() -> Self {
        let workers = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(2, 4);
        Self::new(workers)
    }

    pub fn spawn(&mut self, task: impl FnOnce() + Send + 'static) {
        if self.workers.len() < self.max_workers {
            let shared = Arc::clone(&self.shared);
            let idx = self.workers.len();
            if let Ok(handle) = thread::Builder::new()
                .name(format!("tempo-worker-{idx}"))
                .spawn(move || worker_loop(shared))
            {
                self.workers.push(handle);
            }
        }

        let (lock, cvar) = &*self.shared;
        let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !queue.closed {
            queue.tasks.push_back(Box::new(task));
            cvar.notify_one();
        }
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
            queue.closed = true;
            cvar.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(shared: Arc<(Mutex<QueueState>, Condvar)>) {
    let (lock, cvar) = &*shared;
    loop {
        let task = {
            let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(task) = queue.tasks.pop_front() {
                    break Some(task);
                }
                if queue.closed {
                    break None;
                }
                queue = cvar.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(task) = task else {
            break;
        };
        let _ = catch_unwind(AssertUnwindSafe(task));
    }
}

/// Coordinates background jobs, delivers completion events, and wakes the UI thread.
pub struct JobRunner {
    // Drop `rx` before joining `pool` so in-flight workers skip waking the UI during shutdown.
    rx: Receiver<JobEvent>,
    tx: Sender<JobEvent>,
    pool: WorkerPool,
    waker: WakeFn,
    waveform_builder: Option<WaveformBuilder>,
    pending_imports: usize,
}

impl JobRunner {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            rx,
            tx,
            pool: WorkerPool::default_bounded(),
            waker: Arc::new(|| {}),
            waveform_builder: None,
            pending_imports: 0,
        }
    }

    /// Attach the platform UI wake callback and optional GPU waveform builder.
    pub fn configure(&mut self, waker: WakeFn, waveform_builder: Option<WaveformBuilder>) {
        self.waker = waker;
        self.waveform_builder = waveform_builder;
    }

    pub fn pending_imports(&self) -> usize {
        self.pending_imports
    }

    pub fn submit_bounce(
        &mut self,
        job: impl FnOnce() -> Result<BounceReport, String> + Send + 'static,
    ) {
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        self.pool.spawn(move || {
            let result = match catch_unwind(AssertUnwindSafe(job)) {
                Ok(res) => res,
                Err(_) => Err("bounce worker panicked".to_string()),
            };
            if tx.send(JobEvent::BounceFinished(result)).is_ok() {
                waker();
            }
        });
    }

    pub fn submit_asset_decode(
        &mut self,
        path: PathBuf,
        name: String,
        asset_id: AudioAssetId,
        expand_unknown_duration: bool,
    ) {
        self.pending_imports += 1;
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let builder = self.waveform_builder.clone();
        self.pool.spawn(move || {
            let result = match catch_unwind(AssertUnwindSafe(move || {
                let audio = Arc::new(AudioData::decode_file(&path)?);
                let gpu_waveform = builder.as_ref().map(|b| b.build(&audio));
                Ok(DecodedAudioAsset {
                    audio,
                    gpu_waveform,
                })
            })) {
                Ok(res) => res,
                Err(_) => Err("audio import worker panicked".to_string()),
            };
            if tx
                .send(JobEvent::AssetDecoded {
                    asset_id,
                    name,
                    expand_unknown_duration,
                    result,
                })
                .is_ok()
            {
                waker();
            }
        });
    }

    pub fn try_recv(&mut self) -> Option<JobEvent> {
        let event = self.rx.try_recv().ok()?;
        if matches!(event, JobEvent::AssetDecoded { .. }) {
            self.pending_imports = self.pending_imports.saturating_sub(1);
        }
        Some(event)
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
        runner.configure(
            Arc::new(move || {
                wakes_clone.fetch_add(1, Ordering::AcqRel);
            }),
            None,
        );

        runner.submit_bounce(|| panic!("simulated worker panic"));
        runner.submit_bounce(|| {
            Ok(BounceReport {
                path: PathBuf::from("test.wav"),
                sample_rate: 48_000,
                frames: 48_000,
                peak_linear: 0.5,
            })
        });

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
        runner.submit_asset_decode(
            PathBuf::from("/nonexistent/tempo-missing-test-audio.wav"),
            "missing.wav".to_string(),
            AudioAssetId(99),
            false,
        );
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
}
