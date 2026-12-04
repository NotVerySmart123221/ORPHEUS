//! Dedicated per-room OS thread workers with panic isolation and parallel tick fan-out.
//!
//! Each active match room (`MatchId`) owns a persistent OS thread (`orpheus-room-<id>`)
//! so independent rooms execute on isolated worker threads without blocking each other's
//! 16ms command-frame budget, while keeping the UDP router/cipher table in `State`.

use std::{
    collections::HashMap,
    sync::mpsc,
    thread::{self, JoinHandle},
};

use super::{MatchId, Room, RoomError, RoomStage, guard_room};

type RoomJob = Box<dyn FnOnce() + Send + 'static>;

/// A persistent dedicated worker thread bound to a single match room.
pub(super) struct RoomThread {
    tx: Option<mpsc::Sender<RoomJob>>,
    handle: Option<JoinHandle<()>>,
}

impl RoomThread {
    pub(super) fn spawn(id: MatchId) -> Self {
        let (tx, rx) = mpsc::channel::<RoomJob>();
        let name = format!("orpheus-room-{:08x}", id[0] as u32);
        let handle = thread::Builder::new()
            .name(name)
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .ok();
        Self {
            tx: handle.as_ref().map(|_| tx),
            handle,
        }
    }

    /// Dispatch a room-scoped job asynchronously onto this room's dedicated thread,
    /// returning a receiver that yields `(Room, Result<T, RoomError>)` when complete.
    pub(super) fn dispatch<T, F>(
        &self,
        mut room: Room,
        stage: RoomStage,
        work: F,
    ) -> mpsc::Receiver<(Room, Result<T, RoomError>)>
    where
        T: Send + 'static,
        F: FnOnce(&mut Room) -> Result<T, RoomError> + Send + 'static,
    {
        let (reply_tx, reply_rx) = mpsc::channel();
        if let Some(tx) = &self.tx {
            let reply_clone = reply_tx.clone();
            let job: RoomJob = Box::new(move || {
                let result = guard_room(&mut room, stage, work);
                let _ = reply_clone.send((room, result));
            });
            if tx.send(job).is_ok() {
                return reply_rx;
            }
            // Send failed: unreachable unless worker exited; fall through is not needed
            // because `room` was moved into `job`.
            return reply_rx;
        }
        let result = guard_room(&mut room, stage, work);
        let _ = reply_tx.send((room, result));
        reply_rx
    }
}

impl Drop for RoomThread {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Registry of dedicated per-room worker threads indexed by `MatchId`.
#[derive(Default)]
pub(super) struct RoomThreadPool {
    workers: HashMap<MatchId, RoomThread>,
}

impl RoomThreadPool {
    pub(super) fn ensure(&mut self, id: MatchId) -> &RoomThread {
        self.workers
            .entry(id)
            .or_insert_with(|| RoomThread::spawn(id))
    }

    pub(super) fn remove(&mut self, id: &MatchId) {
        self.workers.remove(id);
    }
}
