use crate::snapshot::ArrangementSnapshot;
use crate::triple_buffer::{TripleBufferRx, TripleBufferTx, triple_buffer};

/// Latest desired transport state published from the control thread to the audio thread.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TransportCommand {
    pub playing: bool,
    pub seek_sample: u64,
    pub seek_gen: u64,
    /// Monotonically incremented on each playback start so stale in-flight audible slices
    /// from a previous pause/play cycle are ignored.
    pub play_gen: u64,
    /// Tempo (BPM) used to compute `seek_sample`, allowing exact rescaling if a tempo change
    /// lands in the same audio block as a seek.
    pub seek_bpm: f64,
}

/// Control-thread (UI) write half of the wait-free SPSC audio control channel.
pub struct EngineControlTx<T = ArrangementSnapshot> {
    snapshot: TripleBufferTx<T>,
    transport: TripleBufferTx<TransportCommand>,
}

/// Audio-thread (realtime) read half of the wait-free SPSC audio control channel.
pub struct EngineControlRx<T = ArrangementSnapshot> {
    snapshot: TripleBufferRx<T>,
    transport: TripleBufferRx<TransportCommand>,
}

/// Create a linked SPSC `(EngineControlTx, EngineControlRx)` pair seeded with `initial_snapshot`.
pub fn engine_control<T: Send>(initial_snapshot: T) -> (EngineControlTx<T>, EngineControlRx<T>) {
    let (snap_tx, snap_rx) = triple_buffer(initial_snapshot);
    let (transport_tx, transport_rx) = triple_buffer(TransportCommand::default());
    (
        EngineControlTx {
            snapshot: snap_tx,
            transport: transport_tx,
        },
        EngineControlRx {
            snapshot: snap_rx,
            transport: transport_rx,
        },
    )
}

impl<T: Send> EngineControlTx<T> {
    /// Publish the latest snapshot to the audio thread (wait-free, latest-state-wins) and
    /// immediately drop any displaced or previously retired snapshot on this thread.
    pub fn publish_snapshot(&mut self, snapshot: T) {
        self.snapshot.publish(snapshot);
    }

    /// Reclaim and drop the previous snapshot retired by the audio thread once it has swapped
    /// onto the latest published snapshot. Returns `true` if a retired snapshot was freed.
    pub fn reclaim_snapshot(&mut self) -> bool {
        self.snapshot.reclaim()
    }

    /// Publish the latest desired transport state (`playing`, `seek_sample`, `seek_gen`, `seek_bpm`).
    pub fn publish_transport(&mut self, cmd: TransportCommand) {
        self.transport.publish(cmd);
    }
}

impl<T: Send> EngineControlRx<T> {
    /// Swap in the latest published snapshot if one is pending (wait-free, zero allocations or drops).
    /// Returns `true` if a new snapshot became active.
    pub fn pull_snapshot(&mut self) -> bool {
        self.snapshot.pull()
    }

    /// Borrow the currently active snapshot on the audio thread.
    pub fn snapshot(&self) -> &T {
        self.snapshot.get()
    }

    /// Read the most recent consistent `TransportCommand` on the audio thread (wait-free).
    pub fn read_transport(&mut self) -> TransportCommand {
        let _ = self.transport.pull();
        *self.transport.get()
    }
}
