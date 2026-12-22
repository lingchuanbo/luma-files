//! Epoch-based guest watchdog shared by the content, viewer and filesystem
//! runtimes.
//!
//! Every plugin gets its own wasmtime [`Engine`] (and therefore its own
//! epoch). When `HostOptions::call_timeout` is `Some`, the engine is built
//! with epoch interruption enabled and a small background thread increments
//! its epoch every [`TICK_INTERVAL`] (20 ms) for as long as the plugin value
//! lives. Around each guest entry point the host arms the store with
//! `ceil(limit / TICK_INTERVAL)` ticks; if the guest is still running when the
//! deadline passes, wasmtime traps it with [`Trap::Interrupt`] at the next
//! loop back-edge or function entry, and the host maps that single trap to
//! [`HostError::Timeout`].
//!
//! Limits of the mechanism, deliberately accepted:
//!
//! * Interruption is cooperative at wasm back-edges/prologues and only fires
//!   when the epoch is incremented, so the timeout is accurate to roughly one
//!   tick (the guest can overrun its limit by up to about [`TICK_INTERVAL`]).
//! * Host callbacks (the `host`/`types` imports, WASI calls) are not
//!   interrupted; a guest blocked inside one of those waits for it to return
//!   before the epoch trap is observed.
//! * Host code can mark a call as held: while the shared
//!   [`Watchdog::host_hold`] flag is set, the ticker skips advancing the
//!   epoch. The filesystem runtime raises it around a progress reporter,
//!   which may block to wait out a user Pause, so paused time is not charged
//!   to the guest call's budget. Only host code can set the flag; a guest
//!   cannot. A guest blocked in an ordinary host import still consumes its
//!   budget once the import returns.
//! * After an interruption wasmtime 52 refuses to re-enter the component
//!   instance. The interrupted plugin value is poisoned (`HostState::poisoned`)
//!   and every later call fails fast; the caller must drop it and open a fresh
//!   instance.
//! * With `call_timeout: None` the engine is compiled without epoch
//!   interruption, no ticker thread is spawned, and guest calls (including
//!   `shutdown`) are unbounded.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use wasmtime::{Config, Engine, Store, Trap};

use crate::error::HostError;
use crate::host::HostState;

/// Default maximum wall-clock time for one guest call (10 seconds).
///
/// Used by [`HostOptions::new`](crate::HostOptions::new) and by runtime code
/// paths that need a limit while no caller-supplied timeout is available.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// How often the watchdog thread advances the engine epoch (20 ms). The
/// effective timeout granularity is one tick: a limit is rounded up to a whole
/// number of ticks, with a minimum of one.
pub(crate) const TICK_INTERVAL: Duration = Duration::from_millis(20);

/// Limit applied to guest code that runs while closing or shutting down
/// (`lifecycle::shutdown`, dropping a viewer session resource).
pub(crate) const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(250);

/// Deadline used between guest calls: far enough that the ticker could never
/// reach it, so stray guest execution outside a guarded call is not mistaken
/// for a timeout. Only safe because every guest entry point re-arms the store.
const IDLE_TICKS: u64 = u64::MAX / 2;

/// One plugin's wasmtime engine plus the ticker thread that advances its epoch.
///
/// The ticker runs from [`Watchdog::new`] until [`Watchdog::stop`] (called by
/// the plugin's `shutdown`, and again from `Drop` as a safety net). Dropping a
/// `Watchdog` joins the thread, so no ticker outlives its plugin.
pub(crate) struct Watchdog {
    engine: Engine,
    timeout: Option<Duration>,
    ticker: Option<Ticker>,
    /// Set while host code is holding the guest (a blocking progress
    /// reporter waiting out a Pause); the ticker does not advance the epoch
    /// then. Shared with the ticker thread and with `HostState`.
    host_hold: Arc<AtomicBool>,
}

struct Ticker {
    stop_tx: SyncSender<()>,
    handle: JoinHandle<()>,
}

impl Ticker {
    fn stop(self) {
        // Wakes `recv_timeout` immediately; the thread exits without another
        // tick once it observes the message (or a disconnected channel).
        let _ = self.stop_tx.send(());
        let _ = self.handle.join();
    }
}

impl Watchdog {
    /// Build the plugin engine and, when `timeout` is `Some`, enable epoch
    /// interruption and start the ticker thread.
    pub(crate) fn new(timeout: Option<Duration>) -> Result<Self, HostError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        if timeout.is_some() {
            config.epoch_interruption(true);
        }
        let engine = Engine::new(&config)
            .map_err(|error| HostError::wasm(format!("failed to create wasm engine: {error}")))?;
        let host_hold = Arc::new(AtomicBool::new(false));
        let ticker = match timeout {
            Some(_) => Some(spawn_ticker(&engine, Arc::clone(&host_hold))?),
            None => None,
        };
        Ok(Self {
            engine,
            timeout,
            ticker,
            host_hold,
        })
    }

    /// The engine every component, linker and store for this plugin uses.
    pub(crate) fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Stop and join the ticker thread. Idempotent.
    pub(crate) fn stop(&mut self) {
        if let Some(ticker) = self.ticker.take() {
            ticker.stop();
        }
    }

    /// Disarm the deadline for the time between guest calls (call right after
    /// `Store::new`, before instantiation can run any start function).
    pub(crate) fn idle<T>(&self, store: &mut Store<T>) {
        if self.timeout.is_some() {
            store.set_epoch_deadline(IDLE_TICKS);
        }
    }

    /// The host-held flag shared with the ticker. While it is `true` the
    /// ticker does not advance the epoch, so time the guest spends blocked in
    /// a host-held import (a filesystem progress reporter waiting out a user
    /// Pause) does not count against the call's timeout.
    pub(crate) fn host_hold(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.host_hold)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_ticker(engine: &Engine, host_hold: Arc<AtomicBool>) -> Result<Ticker, HostError> {
    let ticker_engine = engine.clone();
    let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(1);
    let handle = thread::Builder::new()
        .name("nohrs-plugin-watchdog".to_owned())
        .spawn(move || {
            loop {
                match stop_rx.recv_timeout(TICK_INTERVAL) {
                    // Stop requested, or the `Watchdog` (and with it the
                    // sender) was dropped without an explicit stop.
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {
                        // A held guest is not running: host code (a paused
                        // progress reporter) is blocked on the user. Do not
                        // charge that time to the call's budget.
                        if !host_hold.load(Ordering::Relaxed) {
                            ticker_engine.increment_epoch();
                        }
                    }
                }
            }
        })
        .map_err(|error| {
            HostError::wasm(format!("failed to spawn plugin watchdog thread: {error}"))
        })?;
    Ok(Ticker { stop_tx, handle })
}

/// Run one guest call with the watchdog armed for the configured per-call
/// limit.
///
/// The epoch deadline is armed once before `call` and disarmed to the idle
/// deadline afterwards, so a closure that performs several guest calls (the
/// filesystem `list` loop) shares one budget covering the whole operation.
///
/// On error, [`Trap::Interrupt`] is mapped to [`HostError::Timeout`] and
/// poisons the store; any other error is reported as [`HostError::Wasm`] with
/// the existing "`{context} trapped: ...`" wording and does not set the poison
/// flag (wasmtime itself refuses re-entry after any other trap, which surfaces
/// as a normal `Wasm` error on the next call).
pub(crate) fn guard_call<T>(
    watchdog: &Watchdog,
    store: &mut Store<HostState>,
    context: &str,
    call: impl FnOnce(&mut Store<HostState>) -> wasmtime::Result<T>,
) -> Result<T, HostError> {
    guard_call_with_limit(
        watchdog,
        store,
        context,
        watchdog.timeout.unwrap_or(DEFAULT_CALL_TIMEOUT),
        call,
    )
}

/// Like [`guard_call`], but with an explicit limit for this call (used for
/// shutdown and session-drop paths). When the watchdog is disabled the call is
/// unbounded, as documented on [`Watchdog`].
pub(crate) fn guard_call_with_limit<T>(
    watchdog: &Watchdog,
    store: &mut Store<HostState>,
    context: &str,
    limit: Duration,
    call: impl FnOnce(&mut Store<HostState>) -> wasmtime::Result<T>,
) -> Result<T, HostError> {
    let armed = watchdog.timeout.is_some();
    if armed {
        store.set_epoch_deadline(ticks_for(limit));
    }
    let outcome = call(store);
    if armed {
        store.set_epoch_deadline(IDLE_TICKS);
    }
    outcome.map_err(|error| {
        let mapped = if is_epoch_interrupt(&error) {
            HostError::timeout(format!(
                "`{context}` ran longer than {limit:?} and was stopped by the watchdog; drop and reopen the plugin"
            ))
        } else {
            HostError::wasm(format!("{context} trapped: {error}"))
        };
        if matches!(mapped, HostError::Timeout(_)) {
            store.data_mut().poison();
        }
        mapped
    })
}

/// Number of ticks whose sum covers `limit` (at least one).
fn ticks_for(limit: Duration) -> u64 {
    let ticks = limit.as_nanos().div_ceil(TICK_INTERVAL.as_nanos()).max(1);
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// Whether `error` is wasmtime's epoch-deadline trap (and nothing else).
///
/// Only [`Trap::Interrupt`] is classified as a timeout; guest `unreachable`,
/// stack exhaustion and host-raised errors stay [`HostError::Wasm`].
fn is_epoch_interrupt(error: &wasmtime::Error) -> bool {
    matches!(error.downcast_ref::<Trap>(), Some(Trap::Interrupt))
        || matches!(
            error.root_cause().downcast_ref::<Trap>(),
            Some(Trap::Interrupt)
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_round_up_to_whole_ticks_with_a_minimum_of_one() {
        assert_eq!(ticks_for(Duration::ZERO), 1);
        assert_eq!(ticks_for(Duration::from_millis(1)), 1);
        assert_eq!(ticks_for(Duration::from_millis(20)), 1);
        assert_eq!(ticks_for(Duration::from_millis(21)), 2);
        assert_eq!(ticks_for(Duration::from_millis(200)), 10);
        assert_eq!(ticks_for(Duration::from_secs(10)), 500);
        assert_eq!(ticks_for(Duration::from_secs(u64::MAX)), u64::MAX);
    }
}
