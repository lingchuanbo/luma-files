//! Progress, cancellation, pause and a speed limit for the long filesystem
//! operations: copy, move, delete, and the archive tools the explorer runs.
//!
//! The work happens on a background thread while the window draws; a
//! [`TransferProgress`] is the small lock-free-ish board the two share. The
//! worker bumps the counters and checks [`TransferProgress::cancelled`] between
//! entries (and, for a large file, inside its copy loop); the dialog reads
//! [`TransferProgress::snapshot`] each frame, its Cancel button calls
//! [`TransferProgress::cancel`], its Pause button flips [`TransferProgress::pause`],
//! and [`TransferProgress::throttle`] keeps a run within the bytes-per-second
//! limit the config asks for. A cancelled operation reports
//! [`Error::Cancelled`](nohrs_core::errors::Error::Cancelled) so callers can
//! tell "the user stopped it" from "it went wrong".

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nohrs_core::errors::{Error, Result};

/// How long [`TransferProgress::wait`] sleeps between looks at the pause flag.
const PAUSE_POLL: Duration = Duration::from_millis(30);

/// One operation's progress, shared between the worker and the window.
#[derive(Debug, Default)]
pub struct TransferProgress {
    cancelled: AtomicBool,
    /// The user asked it to hold still; the worker blocks at its next check.
    paused: AtomicBool,
    /// Bytes finished so far.
    done: AtomicU64,
    /// Bytes expected in total; zero while it is not known (the bar runs
    /// indeterminate then).
    total: AtomicU64,
    /// Top-level items finished, out of the batch size.
    items_done: AtomicU64,
    items_total: AtomicU64,
    /// Files finished inside those items, for a folder copy.
    files_done: AtomicU64,
    /// What the worker is on now: the entry being copied, or an archive being
    /// unpacked.
    detail: Mutex<String>,
    /// When the first byte moved, for the speed limit's average.
    started: Mutex<Option<Instant>>,
    /// Bytes per second the run may not exceed; zero is no limit.
    limit: AtomicU64,
}

/// A copy of the counters for one frame of the dialog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransferSnapshot {
    /// What the worker is on now.
    pub detail: String,
    /// Bytes finished.
    pub done: u64,
    /// Bytes expected, or zero while unknown.
    pub total: u64,
    /// Top-level items finished.
    pub items_done: u64,
    /// Top-level items in the batch.
    pub items_total: u64,
    /// Files finished inside those items.
    pub files_done: u64,
    /// The user asked for it to stop.
    pub cancelled: bool,
    /// The user asked it to hold still.
    pub paused: bool,
    /// Bytes per second the run may not exceed; zero is no limit.
    pub limit: u64,
}

impl TransferProgress {
    /// A board for a batch of `items` top-level entries.
    pub fn new(items: u64) -> Arc<Self> {
        let progress = Self::default();
        progress.items_total.store(items, Ordering::Relaxed);
        Arc::new(progress)
    }

    /// Asks the worker to stop; it does so at its next check.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether the user asked for it to stop.
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Holds the run still: the worker blocks at its next [`Self::wait`].
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
    }

    /// Lets a paused run go on.
    pub fn resume(&self) {
        self.paused.store(false, Ordering::Relaxed);
    }

    /// Whether the run is held still.
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Caps the run at `bytes_per_second`; zero removes the cap. A copy already
    /// running picks it up at its next chunk.
    pub fn set_speed_limit(&self, bytes_per_second: u64) {
        self.limit.store(bytes_per_second, Ordering::Relaxed);
    }

    /// The cap in bytes per second; zero when there is none.
    pub fn speed_limit(&self) -> u64 {
        self.limit.load(Ordering::Relaxed)
    }

    /// Blocks while the run is paused and fails when it is cancelled meanwhile.
    /// Called between entries and inside a large file's copy loop.
    pub fn wait(&self) -> Result<()> {
        loop {
            if self.cancelled() {
                return Err(self.cancelled_error());
            }
            if !self.paused() {
                return Ok(());
            }
            std::thread::sleep(PAUSE_POLL);
        }
    }

    /// Sleeps as long as the speed cap says the bytes moved so far should have
    /// taken: the run's average never exceeds the limit.
    pub fn throttle(&self) {
        let limit = self.speed_limit();
        if limit == 0 {
            return;
        }
        let started = {
            let mut started = match self.started.lock() {
                Ok(started) => started,
                Err(poisoned) => poisoned.into_inner(),
            };
            *started.get_or_insert_with(Instant::now)
        };
        let done = self.done.load(Ordering::Relaxed);
        let expected = Duration::from_secs_f64(done as f64 / limit as f64);
        if let Some(rest) = expected.checked_sub(started.elapsed())
            && !rest.is_zero()
        {
            std::thread::sleep(rest.min(Duration::from_secs(2)));
        }
    }

    /// The error a cancelled operation ends with.
    pub fn cancelled_error(&self) -> Error {
        Error::Cancelled
    }

    /// Adds finished bytes to the bar.
    pub fn add_bytes(&self, bytes: u64) {
        self.done.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Sets the expected bytes once they are known.
    pub fn set_total(&self, bytes: u64) {
        self.total.store(bytes, Ordering::Relaxed);
    }

    /// Adds to the expected bytes, for a batch counted as it goes.
    pub fn add_total(&self, bytes: u64) {
        self.total.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Notes the entry the worker just started.
    pub fn set_detail(&self, detail: impl Into<String>) {
        if let Ok(mut current) = self.detail.lock() {
            *current = detail.into();
        }
    }

    /// Counts one top-level item finished.
    pub fn item_done(&self) {
        self.items_done.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts `count` top-level items finished, for a batch done in chunks.
    pub fn items_added(&self, count: usize) {
        self.items_done.fetch_add(count as u64, Ordering::Relaxed);
    }

    /// Counts one file finished inside an item.
    pub fn file_done(&self) {
        self.files_done.fetch_add(1, Ordering::Relaxed);
    }

    /// What the dialog draws this frame.
    pub fn snapshot(&self) -> TransferSnapshot {
        TransferSnapshot {
            detail: self
                .detail
                .lock()
                .map(|detail| detail.clone())
                .unwrap_or_default(),
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
            items_done: self.items_done.load(Ordering::Relaxed),
            items_total: self.items_total.load(Ordering::Relaxed),
            files_done: self.files_done.load(Ordering::Relaxed),
            cancelled: self.cancelled(),
            paused: self.paused(),
            limit: self.speed_limit(),
        }
    }
}

/// Waits out a pause and fails with [`Error::Cancelled`] when the user asked
/// the run to stop; called between entries.
pub fn check(progress: Option<&TransferProgress>) -> Result<()> {
    match progress {
        Some(progress) => progress.wait(),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_add_up_and_a_snapshot_copies_them() {
        let progress = TransferProgress::new(3);
        progress.set_total(100);
        progress.add_bytes(40);
        progress.set_detail("a.bin");
        progress.file_done();
        progress.item_done();
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.done, 40);
        assert_eq!(snapshot.total, 100);
        assert_eq!(snapshot.items_done, 1);
        assert_eq!(snapshot.items_total, 3);
        assert_eq!(snapshot.files_done, 1);
        assert_eq!(snapshot.detail, "a.bin");
        assert!(!snapshot.cancelled);
    }

    #[test]
    fn cancelling_is_visible_and_ends_the_run_with_the_cancelled_error() {
        let progress = TransferProgress::new(1);
        assert!(check(Some(&progress)).is_ok());
        progress.cancel();
        assert!(progress.cancelled());
        assert!(progress.snapshot().cancelled);
        assert!(matches!(check(Some(&progress)), Err(Error::Cancelled)));
        assert!(check(None).is_ok());
    }

    #[test]
    fn a_paused_run_waits_and_goes_on_when_it_is_resumed() {
        let progress = TransferProgress::new(1);
        progress.pause();
        assert!(progress.paused());
        assert!(progress.snapshot().paused);
        let waiter = {
            let progress = Arc::clone(&progress);
            std::thread::spawn(move || check(Some(&progress)).is_ok())
        };
        std::thread::sleep(Duration::from_millis(80));
        assert!(!waiter.is_finished(), "the check is still waiting");
        progress.resume();
        assert!(waiter.join().unwrap(), "the run went on");
        assert!(!progress.paused());

        // Cancelling while paused ends the wait with the cancelled error.
        progress.pause();
        let waiter = {
            let progress = Arc::clone(&progress);
            std::thread::spawn(move || check(Some(&progress)))
        };
        std::thread::sleep(Duration::from_millis(80));
        progress.cancel();
        assert!(matches!(waiter.join().unwrap(), Err(Error::Cancelled)));
    }

    #[test]
    fn a_speed_limit_holds_the_run_to_its_rate() {
        let progress = TransferProgress::new(1);
        progress.set_speed_limit(100_000);
        assert_eq!(100_000, progress.snapshot().limit);
        progress.add_bytes(50_000);
        let started = Instant::now();
        progress.throttle();
        // 50 kB at 100 kB/s is half a second; the sleep is allowed to be short
        // by a scheduling tick, never absent.
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "throttle slept {:?}",
            started.elapsed()
        );
        // With no cap it does not sleep.
        progress.set_speed_limit(0);
        let started = Instant::now();
        progress.throttle();
        assert!(started.elapsed() < Duration::from_millis(100));
    }
}
