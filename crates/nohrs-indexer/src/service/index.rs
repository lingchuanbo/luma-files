use crate::protocol;

mod tracked;
use std::{
    io,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use tracked::Tracked;

type Snapshot = Vec<Arc<protocol::Volume>>;

#[derive(Default)]
struct Published {
    volumes: Option<Arc<Snapshot>>,
    generation: u64,
    stopped: bool,
    refreshing: bool,
    /// A rebuild (forced or the first one) is being built right now. A
    /// refresh asked for during it is already answered by that build.
    building: bool,
    /// Names read so far while the first snapshot is being built.
    progress: u64,
}

#[derive(Default)]
pub(super) struct Index {
    state: Mutex<Published>,
    changed: Condvar,
}

impl Index {
    pub fn snapshot(&self) -> io::Result<Arc<Snapshot>> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(volumes) = &state.volumes {
                return Ok(volumes.clone());
            }
            if state.stopped {
                return Err(io::Error::other("indexer stopped"));
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub fn refresh(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A click while a rebuild is already running asks for what it will
        // publish anyway; queueing another full read only makes the first one
        // look slower. One pending request is enough.
        if state.stopped || state.refreshing || state.building {
            return;
        }
        state.generation = state.generation.wrapping_add(1);
        state.refreshing = true;
        drop(state);
        self.changed.notify_all();
    }

    pub fn status(&self) -> io::Result<protocol::IndexStatus> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(volumes) = &state.volumes else {
            // 第一次建立索引也要能报告进度：调用方据此说明“已读取 N 个名称”，
            // 而不是只能拿到一句“还没好”。
            return Ok(protocol::IndexStatus {
                ready: false,
                refreshing: true,
                entries: state.progress,
            });
        };
        Ok(protocol::IndexStatus {
            ready: true,
            refreshing: state.refreshing,
            entries: volumes.iter().map(|volume| volume.len() as u64).sum(),
        })
    }

    /// The worker starts a build; refreshes arriving before it finishes are
    /// coalesced into it.
    fn begin(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopped {
            return;
        }
        state.building = true;
    }

    /// Names read so far during the first build, for the status answer.
    fn progress(&self, entries: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.progress = entries;
    }

    pub fn stop(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopped = true;
        self.changed.notify_all();
    }

    fn generation(&self) -> Option<u64> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (!state.stopped).then_some(state.generation)
    }

    fn publish(&self, volumes: Snapshot, generation: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = state.volumes.replace(Arc::new(volumes));
        state.building = false;
        // A refresh accepted while this build was running stays pending: the
        // flag must not drop between two builds and make the caller think the
        // index is idle.
        state.refreshing = state.generation != generation;
        drop(state);
        self.changed.notify_all();
        // 释放数百万条旧名称可能耗时，不能占着搜索读取快照的锁。
        drop(previous);
    }

    fn pause(&self, generation: u64) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = self.changed.wait_timeout_while(state, POLL, |state| {
            !state.stopped && state.generation == generation
        });
        if result.is_err() {
            super::log("index worker wait poisoned");
        }
    }
}

const POLL: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(30);
const FALLBACK_REFRESH: Duration = Duration::from_secs(30 * 60);
/// How long a batch that the journal alone cannot answer waits before the
/// volume is read whole again. Rebuilding at once would only rebuild again on
/// the next change to the same record, which is what made a busy volume spend
/// most of its time reading its own table.
const UNMERGEABLE_REBUILD: Duration = Duration::from_secs(5 * 60);

pub(super) fn run(index: &Index) {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    if let Err(error) =
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) }
    {
        super::log(&format!("could not lower index worker priority: {error}"));
    }
    let mut tracked: Vec<Tracked> = Vec::new();
    let mut applied_generation = None;
    let mut missing_retry = None;
    while let Some(generation) = index.generation() {
        let forced = applied_generation != Some(generation);
        if forced {
            index.begin();
        }
        let roots = super::ntfs_volumes();
        let before = tracked.len();
        tracked.retain(|volume| roots.contains(&volume.root));
        let mut changed = before != tracked.len();
        let mut stopping = false;
        for volume in &mut tracked {
            if index.generation().is_none() {
                stopping = true;
                break;
            }
            changed |= update(volume, forced, index);
            volume.save_if_due(false);
        }
        if stopping {
            save_all(&mut tracked);
            return;
        }
        if forced || missing_retry.is_none_or(|last: Instant| last.elapsed() >= RETRY) {
            changed |= add_missing(&mut tracked, &roots, index);
            missing_retry = Some(Instant::now());
        }
        if changed || forced || applied_generation.is_none() {
            index.publish(
                tracked.iter().map(|volume| volume.volume.clone()).collect(),
                generation,
            );
        }
        applied_generation = Some(generation);
        index.pause(generation);
    }
    // The service is stopping: a start from these files catches up on the
    // journal instead of reading every volume again.
    save_all(&mut tracked);
}

fn save_all(tracked: &mut [Tracked]) {
    for volume in tracked {
        volume.save_if_due(true);
    }
}

fn update(volume: &mut Tracked, forced: bool, index: &Index) -> bool {
    // Each volume says how long to wait after a failure: half a minute for a
    // journal that went stale, minutes for a batch only a full read answers.
    if !forced
        && volume
            .retry
            .is_some_and(|last| last.elapsed() < volume.retry_after)
    {
        return false;
    }
    let result = if forced || volume.retry.is_some() {
        volume.rebuild(index)
    } else {
        volume.poll(index)
    };
    match result {
        Ok(changed) => changed,
        Err(error) => {
            super::log(&format!(
                "{}: update failed, retaining snapshot and scheduling rebuild: {error}",
                volume.root
            ));
            volume.retry = Some(Instant::now());
            volume.retry_after = RETRY;
            false
        }
    }
}

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;

fn add_missing(tracked: &mut Vec<Tracked>, roots: &[String], index: &Index) -> bool {
    let mut changed = false;
    for root in roots
        .iter()
        .filter(|root| !tracked.iter().any(|volume| &volume.root == *root))
        .cloned()
        .collect::<Vec<_>>()
    {
        if index.generation().is_none() {
            save_all(tracked);
            return changed;
        }
        match Tracked::build(&root, index) {
            Ok(volume) => {
                tracked.push(volume);
                index.progress(
                    tracked
                        .iter()
                        .map(|volume| volume.volume.len() as u64)
                        .sum(),
                );
                changed = true;
            }
            Err(error) => super::log(&format!("{root}: initial index failed: {error}")),
        }
    }
    changed
}
